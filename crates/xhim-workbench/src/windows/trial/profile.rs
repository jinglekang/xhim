//! The embedded editor has its own TSF thread. Leave the CPUI thread's keyboard alone.
use windows::{
    Win32::{
        Foundation::*,
        System::Com::*,
        UI::{TextServices::*, WindowsAndMessaging::*},
    },
    core::{GUID, Interface, Result},
};
use xhim_tsf::{LocalProfile, LocalService};

const CLASS: GUID = GUID::from_u128(0x6175b47a_ce66_4665_b4d0_d6ccac4eaf9b);
const PROFILE: GUID = GUID::from_u128(0x3fb6b7d1_0b03_4076_99e0_58c40e12d884);
const LANG: u16 = 0x0804;

pub(super) struct Profile {
    service: LocalProfile,
    profiles: ITfInputProcessorProfileMgr,
    manager: ITfThreadMgr,
    keys: ITfKeystrokeMgr,
    token: u32,
    active: bool,
}

impl Profile {
    // Must outlive the RichEdit document and be dropped before CoUninitialize.
    pub(super) fn start(service: LocalService) -> Result<Self> {
        let service = service.bind();
        unsafe {
            let manager: ITfThreadMgr =
                CoCreateInstance(&CLSID_TF_ThreadMgr, None, CLSCTX_INPROC_SERVER)?;
            let profiles: ITfInputProcessorProfileMgr =
                CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)?;
            let keys = manager.cast()?;
            let token = CoRegisterClassObject(
                &CLASS,
                &service.factory(),
                CLSCTX_INPROC_SERVER,
                REGCLS_MULTIPLEUSE,
            )?;
            profiles
                .RegisterProfile(
                    &CLASS,
                    LANG,
                    &PROFILE,
                    &"行鹤输入法".encode_utf16().collect::<Vec<_>>(),
                    &[],
                    0,
                    Default::default(),
                    0,
                    true,
                    TF_RP_LOCALTHREAD,
                )
                .inspect_err(|_| {
                    let _ = CoRevokeClassObject(token);
                })?;
            let mut profile = Self {
                service,
                profiles,
                manager,
                keys,
                token,
                active: false,
            };
            profile.activate()?;
            profile
                .manager
                .cast::<ITfThreadMgrEx>()?
                .ActivateEx(&mut 0, TF_TMAE_NOACTIVATEKEYBOARDLAYOUT)?;
            profile.active = true;
            profile.pin()?;
            Ok(profile)
        }
    }

    fn activate(&self) -> Result<()> {
        unsafe {
            self.profiles.ActivateProfile(
                TF_PROFILETYPE_INPUTPROCESSOR,
                LANG,
                &CLASS,
                &PROFILE,
                Default::default(),
                TF_IPPMF_DONTCARECURRENTINPUTLANGUAGE,
            )
        }
    }

    // Another application can change the active keyboard while we're in the background.
    pub(super) fn pin(&self) -> Result<()> {
        unsafe {
            if self.keys.GetForeground().ok() != Some(CLASS) {
                self.activate()?;
                if self.keys.GetForeground()? != CLASS {
                    return Err(E_FAIL.into());
                }
            }
        }
        Ok(())
    }

    pub(super) fn pump(&self) -> Result<ITfMessagePump> {
        self.manager.cast()
    }

    pub(super) fn handle(&self, msg: &MSG) -> Result<bool> {
        if !matches!(msg.message, WM_KEYDOWN | WM_KEYUP) {
            return Ok(false);
        }
        let (wp, lp) = (msg.wParam, msg.lParam);
        unsafe {
            self.pin()?;
            // Only this RichEdit uses the local sink. The system key dispatcher
            // can decline messages even with the correct foreground profile.
            let events = self.service.events().ok_or(E_FAIL)?;
            let ctx = self.manager.GetFocus()?.GetTop()?;
            if msg.message == WM_KEYDOWN {
                Ok(events.OnTestKeyDown(&ctx, wp, lp)?.as_bool()
                    && events.OnKeyDown(&ctx, wp, lp)?.as_bool())
            } else {
                Ok(events.OnTestKeyUp(&ctx, wp, lp)?.as_bool()
                    && events.OnKeyUp(&ctx, wp, lp)?.as_bool())
            }
        }
    }

    pub(super) fn chinese(&self) -> bool {
        self.service.chinese()
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        unsafe {
            if self.active {
                let _ = self.manager.Deactivate();
            }
            let _ = self
                .profiles
                .UnregisterProfile(&CLASS, LANG, &PROFILE, TF_URP_LOCALTHREAD);
            let _ = CoRevokeClassObject(self.token);
        }
    }
}
