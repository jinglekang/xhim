//! Native MSI actions. MSI owns the COM class, engine, model and logon entry.
//! The profile APIs must run separately for the machine and the interactive user.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    actions::run()
}

#[cfg(windows)]
#[path = "xhim-setup/module.rs"]
mod module;

#[cfg(windows)]
mod actions {
    use std::{env, os::windows::ffi::OsStrExt, path::Path, process::Command};
    use windows::{
        Win32::{
            Foundation::*,
            Security::TOKEN_QUERY,
            System::{Com::*, LibraryLoader::*},
            UI::{
                Input::KeyboardAndMouse::HKL, TextServices::*, WindowsAndMessaging::GetShellWindow,
            },
        },
        core::{BOOL, HSTRING, PCWSTR, Result, s, w},
    };
    use xhim_ipc::Endpoint;
    use xhim_tsf::{CLASS, LANG, PROFILE, install_dir};

    fn is_xhim(p: &TF_INPUTPROCESSORPROFILE) -> bool {
        p.clsid == CLASS && p.guidProfile == PROFILE
    }

    fn available_keyboard(p: &TF_INPUTPROCESSORPROFILE) -> bool {
        p.dwFlags & TF_IPP_FLAG_ENABLED != 0
            && p.dwFlags & TF_IPP_FLAG_SUBSTITUTEDBYINPUTPROCESSOR == 0
            && !is_xhim(p)
            && match p.dwProfileType {
                TF_PROFILETYPE_INPUTPROCESSOR => p.catid == GUID_TFCAT_TIP_KEYBOARD,
                TF_PROFILETYPE_KEYBOARDLAYOUT => !p.hkl.0.is_null(),
                _ => false,
            }
    }

    // Prefer an enabled keyboard in the same language. Do not enable another
    // profile or change the default if there is no alternative on this desktop.
    fn switch_away() -> Result<()> {
        unsafe {
            let profiles: ITfInputProcessorProfileMgr =
                CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)?;
            let mut active = TF_INPUTPROCESSORPROFILE::default();
            profiles.GetActiveProfile(&GUID_TFCAT_TIP_KEYBOARD, &mut active)?;
            if !is_xhim(&active) {
                return Ok(());
            }
            let list = profiles.EnumProfiles(0)?;
            let mut keyboards = Vec::new();
            let mut item = [TF_INPUTPROCESSORPROFILE::default()];
            let mut count = 0;
            loop {
                list.Next(&mut item, &mut count)?;
                if count == 0 {
                    break;
                }
                if available_keyboard(&item[0]) {
                    keyboards.push(item[0]);
                }
            }
            keyboards.sort_by_key(|p| p.langid != active.langid);
            for p in keyboards {
                let mut flags = TF_IPPMF_FORSESSION;
                if p.langid != active.langid {
                    flags |= TF_IPPMF_DONTCARECURRENTINPUTLANGUAGE;
                }
                if profiles
                    .ActivateProfile(
                        p.dwProfileType,
                        p.langid,
                        &p.clsid,
                        &p.guidProfile,
                        p.hkl,
                        flags,
                    )
                    .is_ok()
                {
                    break;
                }
            }
            Ok(())
        }
    }

    // Install only this profile for the invoking user. Never replace the default layout.
    fn set_enabled(enabled: bool) -> Result<()> {
        let spec = HSTRING::from(format!("0x{LANG:04X}:{{{CLASS:?}}}{{{PROFILE:?}}}"));
        unsafe {
            let dll = LoadLibraryExW(w!("input.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
            let result = if let Some(proc) = GetProcAddress(dll, s!("InstallLayoutOrTip")) {
                let enable: unsafe extern "system" fn(PCWSTR, u32) -> BOOL =
                    std::mem::transmute(proc);
                if enable(PCWSTR(spec.as_ptr()), u32::from(!enabled)).as_bool() {
                    Ok(())
                } else {
                    Err(E_FAIL.into())
                }
            } else {
                Err(E_NOTIMPL.into())
            };
            let _ = FreeLibrary(dll);
            result
        }
    }

    fn categories(register: bool) -> Result<()> {
        unsafe {
            let manager: ITfCategoryMgr =
                CoCreateInstance(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER)?;
            let supported = [
                GUID_TFCAT_TIP_KEYBOARD,
                GUID_TFCAT_TIPCAP_SYSTRAYSUPPORT,
                GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT,
                GUID_TFCAT_TIPCAP_UIELEMENTENABLED,
            ];
            if register {
                for id in &supported {
                    manager.RegisterCategory(&CLASS, id, &CLASS)?;
                }
            } else {
                for id in supported.iter().rev() {
                    manager.UnregisterCategory(&CLASS, id, &CLASS)?;
                }
            }
            Ok(())
        }
    }

    fn configure(module: &Path, install: bool) -> Result<()> {
        unsafe {
            let profiles: ITfInputProcessorProfileMgr =
                CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)?;
            if !install {
                profiles.UnregisterProfile(&CLASS, LANG, &PROFILE, 0)?;
                return categories(false);
            }
            categories(true)?;
            let name: Vec<_> = "行鹤输入法".encode_utf16().collect();
            let icon: Vec<_> = module.as_os_str().encode_wide().collect();
            profiles.RegisterProfile(
                &CLASS,
                LANG,
                &PROFILE,
                &name,
                &icon,
                (-101i32) as u32,
                HKL::default(),
                0,
                false,
                0,
            )
        }
    }

    #[test]
    fn only_enabled_alternative_keyboards_can_replace_xhim() {
        let mut p = TF_INPUTPROCESSORPROFILE {
            clsid: CLASS,
            guidProfile: PROFILE,
            langid: LANG,
            dwFlags: TF_IPP_FLAG_ENABLED,
            dwProfileType: TF_PROFILETYPE_INPUTPROCESSOR,
            catid: GUID_TFCAT_TIP_KEYBOARD,
            ..Default::default()
        };
        assert!(is_xhim(&p));
        assert!(!available_keyboard(&p));
        p.clsid = CLSID_TF_InputProcessorProfiles;
        assert!(available_keyboard(&p));
        p.dwFlags = 0;
        assert!(!available_keyboard(&p));
        p.dwFlags = TF_IPP_FLAG_ENABLED;
        p.catid = GUID_TFCAT_TIP_HANDWRITING;
        assert!(!available_keyboard(&p));
        p.dwProfileType = TF_PROFILETYPE_KEYBOARDLAYOUT;
        assert!(!available_keyboard(&p));
        p.hkl = HKL(1usize as _);
        assert!(available_keyboard(&p));
        p.dwFlags |= TF_IPP_FLAG_SUBSTITUTEDBYINPUTPROCESSOR;
        assert!(!available_keyboard(&p));
    }

    pub fn run() -> std::result::Result<(), Box<dyn std::error::Error>> {
        let action = env::args().nth(1).ok_or("missing action")?;
        #[cfg(xhim_bundle)]
        if action == "check-payload" {
            let mut paths = env::args_os().skip(2);
            let x64 = paths.next().ok_or("missing x64 TSF DLL")?;
            let x86 = paths.next().ok_or("missing x86 TSF DLL")?;
            return Ok(super::module::check_payload([
                Path::new(&x64),
                Path::new(&x86),
            ])?);
        }
        let root = install_dir()?;
        let engine = root.join("xhim-engine.exe");
        match action.as_str() {
            "register" | "unregister" | "categories" | "enable" | "disable" | "remove" => unsafe {
                CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
                let result = match action.as_str() {
                    "remove" => {
                        // A missing TSF desktop must not prevent removing the layout.
                        let _ = switch_away();
                        set_enabled(false)
                    }
                    "categories" => categories(true),
                    "enable" | "disable" => set_enabled(action == "enable"),
                    _ => configure(&root.join("xhim_tsf.dll"), action == "register"),
                };
                CoUninitialize();
                result?;
            },
            "deploy" | "repair" | "restore" | "finish" | "retire" => {
                let x86 = xhim_tsf::install_dir_x86()?;
                super::module::apply([&root, &x86], &action)?;
            }
            "stop" => Endpoint::installed(engine)?.pause_for_setup()?,
            "finish-remove" => Endpoint::installed(engine)?.set_maintenance(false)?,
            "start" => {
                let endpoint = Endpoint::installed(engine.clone())?;
                endpoint.set_maintenance(false)?;
                // Never leave an elevated or session-zero decoder behind after setup.
                if unsafe { !GetShellWindow().is_invalid() }
                    && xhim_tsf::unelevated_token(TOKEN_QUERY)?.is_some()
                    && engine.is_file()
                    && !endpoint.starting()?
                    && endpoint.connect().is_err()
                {
                    Command::new(engine).current_dir(root).spawn()?;
                }
            }
            _ => return Err("unknown action".into()),
        }
        Ok(())
    }
}
