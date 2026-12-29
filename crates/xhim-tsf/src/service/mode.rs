//! Windows hosts the GUID_LBI_INPUTMODE button beside the profile's own icon.
mod menu;
use super::State;
use crate::{CLASS, module};
use std::{cell::RefCell, rc::Rc};
use windows::{
    Win32::{
        Foundation::*,
        System::Ole::{CONNECT_E_ADVISELIMIT, CONNECT_E_CANNOTCONNECT, CONNECT_E_NOCONNECTION},
        UI::{TextServices::*, WindowsAndMessaging::*},
    },
    core::{BOOL, BSTR, GUID, IUnknown, Interface, PCWSTR, Ref, Result, implement},
};

const CHINESE_ICON: usize = 102;
const ENGLISH_ICON: usize = 103;
const COOKIE: u32 = 1;

#[test]
fn profile_icon_loads_as_a_transparent_color_crane_at_taskbar_sizes() -> Result<()> {
    use windows::Win32::Graphics::Gdi::{DeleteObject, GetBitmapBits};

    // Resolve the profile's registered resource from the compiled module.
    for size in [16, 20, 24, 32, 40, 48] {
        let mut pixels = vec![0u8; (size * size * 4) as usize];
        unsafe {
            let handle = LoadImageW(
                Some(HINSTANCE(module()?.0)),
                PCWSTR(101 as _),
                IMAGE_ICON,
                size,
                size,
                LR_DEFAULTCOLOR,
            )?;
            let icon = HICON(handle.0);
            let mut info = ICONINFO::default();
            let result = GetIconInfo(icon, &mut info);
            DestroyIcon(icon)?;
            result?;
            let n = GetBitmapBits(
                info.hbmColor,
                pixels.len() as i32,
                pixels.as_mut_ptr().cast(),
            );
            DeleteObject(info.hbmColor.into()).ok()?;
            DeleteObject(info.hbmMask.into()).ok()?;
            assert_eq!(n as usize, pixels.len());
        }
        let (bgra, _) = pixels.as_chunks::<4>();
        assert_eq!(bgra[0][3], 0);
        // The crane must remain legible at the input switcher's smallest size.
        let coverage: usize = bgra.iter().map(|p| usize::from(p[3])).sum();
        assert!(coverage >= bgra.len() * 255 / 3, "thin {size}px icon");
        assert!(
            bgra.iter()
                .any(|&[b, g, r, a]| a > 128 && r > 128 && r > g && r > b)
        );
        assert!(bgra.iter().any(|&[b, g, r, a]| a > 128 && b > g && g > r));
    }
    Ok(())
}

#[test]
fn taskbar_glyphs_have_32_bit_headers_and_transparent_backgrounds() {
    for ico in [
        include_bytes!("../../resources/chinese.ico").as_slice(),
        include_bytes!("../../resources/english.ico").as_slice(),
    ] {
        assert_eq!(&ico[..6], &[0, 0, 1, 0, 6, 0]);
        for (i, size) in [16, 20, 24, 32, 40, 48].into_iter().enumerate() {
            let pos = 6 + i * 16;
            assert_eq!(&ico[pos..pos + 2], &[size, size]);
            assert_eq!(&ico[pos + 4..pos + 8], &[1, 0, 32, 0]);
            let dib = u32::from_le_bytes(ico[pos + 12..pos + 16].try_into().unwrap()) as usize;
            assert_eq!(&ico[dib + 12..dib + 16], &ico[pos + 4..pos + 8]);
            let side = usize::from(size);
            let pixels = &ico[dib + 40..dib + 40 + side * side * 4];
            for i in [0, side - 1, side * (side - 1), side * side - 1] {
                assert_eq!(pixels[i * 4 + 3], 0, "{size}px corner must be transparent");
            }
            assert!(pixels.as_chunks::<4>().0.iter().any(|p| p[3] == 255));
        }
    }
}

#[derive(Default)]
pub(super) struct Updates(RefCell<Option<ITfLangBarItemSink>>);

impl Updates {
    pub(super) fn notify(&self) {
        let sink = self.0.borrow().clone();
        if let Some(sink) = sink {
            unsafe {
                let _ = sink.OnUpdate(TF_LBI_ICON | TF_LBI_TEXT | TF_LBI_TOOLTIP | TF_LBI_STATUS);
            }
        }
    }
}

pub(super) struct Registration {
    bar: ITfLangBarItemMgr,
    item: ITfLangBarItem,
}

impl Registration {
    pub(super) fn attach(manager: &ITfThreadMgr, state: Rc<State>) -> Result<Self> {
        let bar: ITfLangBarItemMgr = manager.cast()?;
        let item: ITfLangBarItem = Button { state }.into();
        unsafe {
            bar.AddItem(&item)?;
        }
        Ok(Self { bar, item })
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        unsafe {
            let _ = self.bar.RemoveItem(&self.item);
        }
    }
}

impl State {
    fn switch_mode(self: &Rc<Self>, chinese: bool) -> Result<()> {
        if self.chinese() == chinese {
            return Ok(());
        }
        let ctx = self.pending.borrow().as_ref().map(|p| p.ctx.clone());
        if let Some(ctx) = ctx {
            self.dispatch(&ctx, super::Key::Toggle)?;
        } else {
            self.toggle();
        }
        Ok(())
    }
}

#[implement(ITfLangBarItemButton, ITfLangBarItem, ITfSource)]
struct Button {
    state: Rc<State>,
}

impl ITfLangBarItem_Impl for Button_Impl {
    fn GetInfo(&self, info: *mut TF_LANGBARITEMINFO) -> Result<()> {
        let mut value = TF_LANGBARITEMINFO {
            clsidService: CLASS,
            guidItem: GUID_LBI_INPUTMODE,
            dwStyle: TF_LBI_STYLE_BTN_BUTTON
                | TF_LBI_STYLE_SHOWNINTRAY
                | TF_LBI_STYLE_TEXTCOLORICON,
            ..Default::default()
        };
        for (dst, src) in value
            .szDescription
            .iter_mut()
            .zip("行鹤中英文切换".encode_utf16())
        {
            *dst = src;
        }
        *unsafe { info.as_mut() }.ok_or(E_POINTER)? = value;
        Ok(())
    }
    fn GetStatus(&self) -> Result<u32> {
        Ok(0)
    }
    fn Show(&self, _: BOOL) -> Result<()> {
        Ok(())
    }
    fn GetTooltipString(&self) -> Result<BSTR> {
        Ok(if self.state.chinese() {
            "行鹤 · 中文混输，单击切换到英文（Shift），右键打开菜单"
        } else {
            "行鹤 · 英文直通，单击切换到中文（Shift），右键打开菜单"
        }
        .into())
    }
}

impl ITfLangBarItemButton_Impl for Button_Impl {
    fn OnClick(&self, click: TfLBIClick, point: &POINT, area: *const RECT) -> Result<()> {
        if click == TF_LBI_CLK_RIGHT {
            return menu::show(&self.state, point, unsafe { area.as_ref() });
        }
        if click == TF_LBI_CLK_LEFT {
            return self.state.switch_mode(!self.state.chinese());
        }
        Ok(())
    }
    // BTN_BUTTON delivers both clicks. BTN_MENU would take over the left click.
    fn InitMenu(&self, _: Ref<ITfMenu>) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn OnMenuSelect(&self, _: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn GetIcon(&self) -> Result<HICON> {
        let resource = if self.state.chinese() {
            CHINESE_ICON
        } else {
            ENGLISH_ICON
        };
        unsafe {
            let handle = LoadImageW(
                Some(HINSTANCE(module()?.0)),
                PCWSTR(resource as *const u16),
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_DEFAULTCOLOR,
            )?;
            Ok(HICON(handle.0))
        }
    }
    fn GetText(&self) -> Result<BSTR> {
        Ok(if self.state.chinese() { "中" } else { "英" }.into())
    }
}

impl ITfSource_Impl for Button_Impl {
    fn AdviseSink(&self, iid: *const GUID, object: Ref<IUnknown>) -> Result<u32> {
        if unsafe { iid.as_ref() } != Some(&ITfLangBarItemSink::IID) {
            return Err(CONNECT_E_CANNOTCONNECT.into());
        }
        let sink = object.ok()?.cast::<ITfLangBarItemSink>()?;
        let mut current = self.state.updates.0.borrow_mut();
        if current.is_some() {
            return Err(CONNECT_E_ADVISELIMIT.into());
        }
        *current = Some(sink);
        Ok(COOKIE)
    }
    fn UnadviseSink(&self, cookie: u32) -> Result<()> {
        if cookie != COOKIE || self.state.updates.0.take().is_none() {
            return Err(CONNECT_E_NOCONNECTION.into());
        }
        Ok(())
    }
}
