//! TSF owns the display decision. Hosts may take over a list at any time.
use super::{Key, Lifetime, State};
use std::{
    cell::{Cell, RefCell},
    ptr,
    rc::{Rc, Weak},
};
use windows::{
    Win32::{Foundation::*, UI::TextServices::*},
    core::{BOOL, BSTR, ComObject, GUID, Result, implement},
};
use xhim_ipc::Request;

const ALL: u32 = TF_CLUIE_DOCUMENTMGR
    | TF_CLUIE_COUNT
    | TF_CLUIE_SELECTION
    | TF_CLUIE_STRING
    | TF_CLUIE_PAGEINDEX
    | TF_CLUIE_CURRENTPAGE;

#[implement(ITfCandidateListUIElementBehavior)]
pub(super) struct List {
    owner: Weak<State>,
    id: Cell<Option<u32>>,
    pub(super) native: Cell<bool>,
    pub(super) visible: Cell<bool>,
    flags: Cell<u32>,
    rows: RefCell<Vec<String>>,
    selected: Cell<u32>,
    pages: RefCell<Vec<u32>>,
    host_layout: Cell<bool>,
    _lifetime: Lifetime,
}

impl List {
    fn page(&self) -> usize {
        self.pages
            .borrow()
            .partition_point(|&start| start <= self.selected.get())
            .saturating_sub(1)
    }

    fn update(&self, rows: Vec<String>, selected: u32, page_size: usize) {
        let mut flags = 0;
        let old_page = self.page();
        if self.selected.replace(selected) != selected {
            flags |= TF_CLUIE_SELECTION;
        }
        if *self.rows.borrow() != rows {
            flags |= TF_CLUIE_STRING | TF_CLUIE_PAGEINDEX;
            if self.rows.borrow().len() != rows.len() {
                flags |= TF_CLUIE_COUNT;
            }
            self.pages
                .replace((0..rows.len() as u32).step_by(page_size).collect());
            self.host_layout.set(false);
            self.rows.replace(rows);
        }
        if self.page() != old_page {
            flags |= TF_CLUIE_CURRENTPAGE;
        }
        self.flags.set(flags);
    }

    fn owner(&self) -> Result<Rc<State>> {
        let owner = self.owner.upgrade().ok_or(E_UNEXPECTED)?;
        // A game may retain an element after focus moves or a new list opens.
        if !owner
            .list
            .borrow()
            .as_ref()
            .is_some_and(|current| ptr::eq(current.get(), self))
        {
            return Err(E_UNEXPECTED.into());
        }
        Ok(owner)
    }

    fn action(&self, key: Key) -> Result<()> {
        let owner = self.owner()?;
        let ctx = owner
            .pending
            .borrow()
            .as_ref()
            .ok_or(E_UNEXPECTED)?
            .ctx
            .clone();
        if owner.busy.get() || !owner.chinese() || super::edit::disabled(&ctx) {
            return Err(E_ACCESSDENIED.into());
        }
        owner.dispatch(&ctx, key)
    }

    fn page_range(&self) -> std::ops::Range<usize> {
        let page = self.page();
        let pages = self.pages.borrow();
        let end = pages
            .get(page + 1)
            .map_or(self.rows.borrow().len(), |&n| n as usize);
        pages[page] as usize..end
    }

    // Only an application that owns the list and supplied its own page
    // boundaries can override the configured number of shortcuts.
    pub(super) fn number_keys(&self, configured: usize) -> usize {
        if self.host_layout.get() && !self.native.get() {
            self.page_range().len()
        } else {
            configured
        }
    }

    pub(super) fn route(&self, key: Key) -> Key {
        if self.native.get() {
            return key;
        }
        match key {
            Key::Page(next) => {
                let pages = self.pages.borrow();
                let page = self.page();
                let target = if next {
                    page + 1
                } else {
                    page.saturating_sub(1)
                };
                let index = pages
                    .get(target)
                    .filter(|_| target != page)
                    .copied()
                    .unwrap_or(self.selected.get());
                Key::Candidate {
                    index: index as usize,
                    confirm: false,
                }
            }
            Key::Pick(row) => {
                if let Some(index) = self.page_range().nth(row) {
                    Key::Candidate {
                        index,
                        confirm: true,
                    }
                } else {
                    Key::Candidate {
                        index: self.selected.get() as usize,
                        confirm: false,
                    }
                }
            }
            _ => key,
        }
    }
}

impl State {
    pub(super) fn end_list(&self) {
        if let Some(list) = self.list.take() {
            if list.visible.replace(false)
                && let Some(pipe) = self.pipe.borrow_mut().as_mut()
            {
                let _ = pipe.send(&Request::Hide);
            }
            if let Some(id) = list.id.take() {
                unsafe {
                    let _ = self.ui.EndUIElement(id);
                }
            }
        }
    }

    // Begin and Update call application code synchronously. Finish the text
    // edit and release RefCell borrows before invoking either callback.
    pub(super) fn publish(self: &Rc<Self>) {
        let (rows, selected, page_size) = {
            let mut pending = self.pending.borrow_mut();
            let Some(p) = pending.as_mut() else { return };
            (
                std::mem::take(&mut p.preview.choices),
                p.preview.highlighted as u32,
                p.preview.page_size,
            )
        };
        if rows.is_empty() {
            self.end_list();
            return;
        }
        let current = self.list.borrow().clone();
        let list = if let Some(list) = current {
            list.update(rows, selected, page_size);
            list
        } else {
            let list = ComObject::new(List {
                owner: Rc::downgrade(self),
                id: Cell::new(None),
                native: Cell::new(false),
                visible: Cell::new(false),
                flags: Cell::new(ALL),
                pages: RefCell::new((0..rows.len() as u32).step_by(page_size).collect()),
                host_layout: Cell::new(false),
                rows: RefCell::new(rows),
                selected: Cell::new(selected),
                _lifetime: Lifetime::new(),
            });
            let Ok(element) = list.cast::<ITfUIElement>() else {
                return;
            };
            self.list.replace(Some(list.clone()));
            let mut show = BOOL(1);
            let mut id = 0;
            if unsafe { self.ui.BeginUIElement(&element, &mut show, &mut id) }.is_err() {
                self.list.take();
                return;
            }
            // Focus can leave during Begin, before the identifier is available.
            if list.owner().is_err() {
                unsafe {
                    let _ = self.ui.EndUIElement(id);
                }
                return;
            }
            list.id.set(Some(id));
            list.native.set(show.as_bool());
            list
        };
        if !list.native.get()
            && list.flags.get() != 0
            && let Some(id) = list.id.get()
        {
            unsafe {
                let _ = self.ui.UpdateUIElement(id);
            }
        }
    }
}

impl ITfUIElement_Impl for List_Impl {
    fn GetDescription(&self) -> Result<BSTR> {
        Ok(BSTR::from("行鹤输入法候选列表"))
    }

    fn GetGUID(&self) -> Result<GUID> {
        Ok(GUID::from_u128(0xf4b29e6c_15d2_4e6a_bca5_739da6d75aaa))
    }

    fn Show(&self, show: BOOL) -> Result<()> {
        let owner = self.owner()?;
        let show = show.as_bool();
        if self.native.replace(show) == show {
            return Ok(());
        }
        if show {
            owner.present();
        } else {
            if self.visible.replace(false)
                && let Some(pipe) = owner.pipe.borrow_mut().as_mut()
            {
                pipe.send(&Request::Hide).map_err(|_| E_FAIL)?;
            }
            self.flags.set(ALL);
            if let Some(id) = self.id.get() {
                unsafe {
                    owner.ui.UpdateUIElement(id)?;
                }
            }
        }
        Ok(())
    }

    fn IsShown(&self) -> Result<BOOL> {
        Ok(self.visible.get().into())
    }
}

impl ITfCandidateListUIElement_Impl for List_Impl {
    fn GetUpdatedFlags(&self) -> Result<u32> {
        Ok(self.flags.get())
    }

    fn GetDocumentMgr(&self) -> Result<ITfDocumentMgr> {
        let owner = self.owner()?;
        let ctx = owner
            .pending
            .borrow()
            .as_ref()
            .ok_or(E_UNEXPECTED)?
            .ctx
            .clone();
        unsafe { ctx.GetDocumentMgr() }
    }

    fn GetCount(&self) -> Result<u32> {
        Ok(self.rows.borrow().len() as u32)
    }

    fn GetSelection(&self) -> Result<u32> {
        Ok(self.selected.get())
    }

    fn GetString(&self, index: u32) -> Result<BSTR> {
        let rows = self.rows.borrow();
        Ok(BSTR::from(
            rows.get(index as usize).ok_or(E_INVALIDARG)?.as_str(),
        ))
    }

    fn GetPageIndex(&self, out: *mut u32, size: u32, count: *mut u32) -> Result<()> {
        if count.is_null() {
            return Err(E_POINTER.into());
        }
        let pages = self.pages.borrow();
        unsafe {
            *count = pages.len() as u32;
        }
        // TSF callers first request the count without supplying an array.
        if out.is_null() || size == 0 {
            return Ok(());
        }
        if (size as usize) < pages.len() {
            return Err(E_INVALIDARG.into());
        }
        unsafe {
            ptr::copy_nonoverlapping(pages.as_ptr(), out, pages.len());
        }
        Ok(())
    }

    fn SetPageIndex(&self, starts: *const u32, count: u32) -> Result<()> {
        let len = self.rows.borrow().len() as u32;
        if starts.is_null() || count == 0 || count > len {
            return Err(E_INVALIDARG.into());
        }
        let pages = unsafe { std::slice::from_raw_parts(starts, count as usize) };
        if pages[0] != 0 || pages[pages.len() - 1] >= len || pages.windows(2).any(|p| p[0] >= p[1])
        {
            return Err(E_INVALIDARG.into());
        }
        self.pages.replace(pages.to_vec());
        self.host_layout.set(true);
        Ok(())
    }

    fn GetCurrentPage(&self) -> Result<u32> {
        Ok(self.page() as u32)
    }
}

impl ITfCandidateListUIElementBehavior_Impl for List_Impl {
    fn SetSelection(&self, index: u32) -> Result<()> {
        if index as usize >= self.rows.borrow().len() {
            return Err(E_INVALIDARG.into());
        }
        self.action(Key::Candidate {
            index: index as usize,
            confirm: false,
        })
    }

    fn Finalize(&self) -> Result<()> {
        // The host confirms a specific absolute row, including row zero.
        // Ordinary Space reaches the engine separately through the key sink.
        self.action(Key::Candidate {
            index: self.selected.get() as usize,
            confirm: true,
        })
    }

    fn Abort(&self) -> Result<()> {
        self.action(Key::Cancel)
    }
}
