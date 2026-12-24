use super::{CLASS, LANG, PROFILE, module_path};
use std::{ffi::OsStr, os::windows::ffi::OsStrExt};
use windows::{
    Win32::{
        Foundation::*,
        System::{Com::*, LibraryLoader::*, Registry::*},
        UI::{Input::KeyboardAndMouse::HKL, TextServices::*},
    },
    core::{BOOL, HRESULT, HSTRING, PCWSTR, Result, s, w},
};

fn server_key() -> HSTRING {
    HSTRING::from(format!(
        r"SOFTWARE\Classes\CLSID\{{{CLASS:?}}}\InprocServer32"
    ))
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain([0]).collect()
}

fn write_server() -> Result<()> {
    let path = module_path()?;
    let key = server_key();
    let mut handle = HKEY::default();
    let mut disposition = REG_CREATE_KEY_DISPOSITION::default();
    unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            &key,
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut handle,
            Some(&mut disposition),
        )
        .ok()?;
        if disposition != REG_CREATED_NEW_KEY {
            let _ = RegCloseKey(handle);
            return Err(HRESULT::from_win32(ERROR_ALREADY_EXISTS.0).into());
        }
        let result = [
            (PCWSTR::null(), wide(path.as_os_str())),
            (w!("ThreadingModel"), wide(OsStr::new("Apartment"))),
        ]
        .into_iter()
        .try_for_each(|(name, data)| {
            RegSetKeyValueW(
                handle,
                None,
                name,
                REG_SZ.0,
                Some(data.as_ptr().cast()),
                (data.len() * 2) as u32,
            )
            .ok()
        });
        let _ = RegCloseKey(handle);
        if result.is_err() {
            let _ = delete_server();
        }
        result
    }
}

fn delete_server() -> Result<()> {
    unsafe {
        for key in [
            server_key(),
            HSTRING::from(format!(r"SOFTWARE\Classes\CLSID\{{{CLASS:?}}}")),
        ] {
            let status = RegDeleteKeyW(HKEY_LOCAL_MACHINE, &key);
            if status != ERROR_FILE_NOT_FOUND {
                status.ok()?;
            }
        }
    }
    Ok(())
}

// Install only this profile for the invoking user. Never replace the default layout.
fn set_enabled(enabled: bool) -> Result<()> {
    let spec = HSTRING::from(format!("0x{LANG:04X}:{{{CLASS:?}}}{{{PROFILE:?}}}"));
    unsafe {
        let dll = LoadLibraryExW(w!("input.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
        let result = if let Some(proc) = GetProcAddress(dll, s!("InstallLayoutOrTip")) {
            let enable: unsafe extern "system" fn(PCWSTR, u32) -> BOOL = std::mem::transmute(proc);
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

fn configure(install: bool) -> Result<()> {
    unsafe {
        let profiles: ITfInputProcessorProfileMgr =
            CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)?;
        let categories: ITfCategoryMgr =
            CoCreateInstance(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER)?;
        let supported = [
            GUID_TFCAT_TIP_KEYBOARD,
            GUID_TFCAT_TIPCAP_SYSTRAYSUPPORT,
            GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT,
        ];
        let module = module_path()?;
        let mut path = vec![0u16; 32768];
        let mut size = (path.len() * 2) as u32;
        let status = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            &server_key(),
            None,
            RRF_RT_REG_SZ,
            None,
            Some(path.as_mut_ptr().cast()),
            Some(&mut size),
        );
        let existing = status != ERROR_FILE_NOT_FOUND;
        if existing {
            status.ok()?;
            if path.get(..size as usize / 2) != Some(&wide(module.as_os_str())) {
                return Err(E_ACCESSDENIED.into());
            }
        }
        if !install {
            if existing {
                set_enabled(false)?;
                profiles.UnregisterProfile(&CLASS, LANG, &PROFILE, 0)?;
                for id in supported.iter().rev() {
                    categories.UnregisterCategory(&CLASS, id, &CLASS)?;
                }
                delete_server()?;
            }
            return Ok(());
        }
        if !existing {
            write_server()?;
        }
        // Re-registering the same DLL refreshes the icon and capabilities without
        // removing the user's profile or changing their preferred input method.
        let name: Vec<_> = "行鹤输入法".encode_utf16().collect();
        let icon: Vec<_> = module.as_os_str().encode_wide().collect();
        let mut added = 0;
        let mut created_profile = false;
        let result = (|| -> Result<()> {
            for id in &supported {
                categories.RegisterCategory(&CLASS, id, &CLASS)?;
                added += 1;
            }
            profiles.RegisterProfile(
                &CLASS,
                LANG,
                &PROFILE,
                &name,
                &icon,
                // Negative indices address an icon group by resource ID.
                (-101i32) as u32,
                HKL::default(),
                0,
                false,
                0,
            )?;
            if !existing {
                created_profile = true;
                set_enabled(true)?;
            }
            Ok(())
        })();
        if result.is_err() && !existing {
            if created_profile {
                let _ = profiles.UnregisterProfile(&CLASS, LANG, &PROFILE, 0);
            }
            for id in supported[..added].iter().rev() {
                let _ = categories.UnregisterCategory(&CLASS, id, &CLASS);
            }
            let _ = delete_server();
        }
        result
    }
}

fn register(install: bool) -> HRESULT {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if hr.is_err() && hr != RPC_E_CHANGED_MODE {
            return hr;
        }
        let result = configure(install);
        if hr.is_ok() {
            CoUninitialize();
        }
        result.into()
    }
}

#[unsafe(no_mangle)]
extern "system" fn DllRegisterServer() -> HRESULT {
    register(true)
}

#[unsafe(no_mangle)]
extern "system" fn DllUnregisterServer() -> HRESULT {
    register(false)
}
