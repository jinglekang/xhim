use super::*;
use xhim_ipc::Listener;

#[test]
fn a_local_input_service_cannot_launch_installed_settings() {
    let editor = Endpoint::local().unwrap();
    use SettingsPage::*;
    for page in [General, Words, Shortcuts, About] {
        let target = Target::Settings(page);
        assert_eq!(target.executable(), "xhim-settings.exe");
        assert_eq!(settings(&editor, page).unwrap_err().code(), E_ACCESSDENIED);
        let command = target.command_line().map(|line| {
            assert_eq!(line.last(), Some(&0));
            let command = String::from_utf16(&line[..line.len() - 1]).unwrap();
            command
                .strip_prefix("xhim-settings.exe ")
                .unwrap()
                .to_owned()
        });
        assert_eq!(
            SettingsPage::from_argument(command.as_deref().map(std::ffi::OsStr::new)),
            Some(page)
        );
    }
    assert!(SettingsPage::from_argument(Some(std::ffi::OsStr::new("--unknown"))).is_none());
}

#[test]
fn denied_launch_checks_are_throttled_without_waiting() {
    let startup = Startup::default();
    let now = Instant::now();
    let denied = || Err(io::Error::from_raw_os_error(ERROR_ACCESS_DENIED.0 as i32));
    let error = startup
        .attempt(now, Trigger::MissingPipe, denied)
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert!(!startup.wait_for_first_key.get());
    startup
        .attempt(now + Duration::from_secs(1), Trigger::Warm, || {
            panic!("repeated denied probe")
        })
        .unwrap();
    let again = now + FIRST_RETRY;
    assert!(
        startup
            .attempt(again, Trigger::MissingPipe, denied)
            .is_err()
    );
    startup
        .attempt(again + FIRST_RETRY, Trigger::MissingPipe, || {
            panic!("missing backoff")
        })
        .unwrap();
}

#[test]
fn repeated_early_exits_back_off_until_a_pipe_is_ready() {
    let startup = Startup::default();
    let mut now = Instant::now();
    // Queueing work succeeds even when the engine exits before opening its pipe.
    for (i, seconds) in [2, 4, 8, 16, 32, 60, 60].into_iter().enumerate() {
        let due = now + Duration::from_secs(seconds);
        startup
            .attempt(now, Trigger::MissingPipe, || Ok(LaunchState::Queued))
            .unwrap();
        assert_eq!(startup.wait_for_first_key.replace(false), i == 0);
        assert_eq!(startup.retry.get().unwrap().0, due);
        startup
            .attempt(due - Duration::from_millis(1), Trigger::Warm, || {
                panic!("early relaunch")
            })
            .unwrap();
        now = due;
    }
    let editor = Endpoint::local().unwrap();
    let (_listener, _stop) = Listener::bind(editor.clone()).unwrap();
    assert!(startup.connect(&editor).is_ok());
    assert!(startup.retry.get().is_none());
    startup
        .attempt(now, Trigger::MissingPipe, || Ok(LaunchState::Queued))
        .unwrap();
    assert_eq!(startup.retry.get().unwrap().0, now + FIRST_RETRY);
    assert!(startup.wait_for_first_key.get());
}

#[test]
fn engine_exit_after_activation_allows_an_immediate_cold_start() {
    let dir = tempfile::tempdir().unwrap();
    let endpoint = Endpoint::installed(dir.path().join("xhim-engine.exe")).unwrap();
    let marker = endpoint.claim_engine().unwrap().unwrap();
    let server = Listener::bind(endpoint.clone()).unwrap();
    let startup = Startup::default();
    startup.warm(&endpoint).unwrap();
    drop(server);
    drop(marker);
    assert!(startup.retry.get().is_none());
    assert!(!startup.wait_for_first_key.get());
    assert!(!endpoint.starting().unwrap());

    let now = Instant::now();
    startup
        .attempt(now, Trigger::MissingPipe, || {
            let _guard = endpoint
                .claim_launch()?
                .expect("the first key can restart the engine");
            Ok(LaunchState::Queued)
        })
        .unwrap();
    assert!(startup.wait_for_first_key.get());
    assert_eq!(startup.retry.get().unwrap().0, now + FIRST_RETRY);
}

#[test]
fn a_shared_startup_waits_once_on_the_first_missing_pipe() {
    for claim in [Endpoint::claim_launch, Endpoint::claim_engine] {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::installed(dir.path().join("xhim-engine.exe")).unwrap();
        let _guard = claim(&endpoint).unwrap().unwrap();
        let startup = Startup::default();
        startup.warm(&endpoint).unwrap();
        assert!(startup.retry.get().is_none());
        assert!(!startup.wait_for_first_key.get());

        startup.prepare(&endpoint, Trigger::MissingPipe).unwrap();
        assert!(startup.wait_for_first_key.get());
        let retry = startup.retry.get().unwrap();
        assert!(startup.connect(&endpoint).is_err());
        assert!(!startup.wait_for_first_key.get());
        assert_eq!(startup.retry.get(), Some(retry));
    }
}

#[test]
fn maintenance_throttles_probes_without_waiting_for_a_cold_start() {
    let startup = Startup::default();
    let now = Instant::now();
    startup
        .attempt(now, Trigger::Warm, || Ok(LaunchState::Maintenance))
        .unwrap();
    assert!(!startup.wait_for_first_key.get());
    startup
        .attempt(now, Trigger::MissingPipe, || {
            panic!("maintenance was not throttled")
        })
        .unwrap();
}

#[test]
fn activation_and_first_key_share_one_attempt_and_wait() {
    let dir = tempfile::tempdir().unwrap();
    let endpoint = Endpoint::installed(dir.path().join("xhim-engine.exe")).unwrap();
    let _pending = endpoint.claim_launch().unwrap().unwrap();
    let startup = Startup::default();
    startup
        .attempt(Instant::now(), Trigger::Warm, || Ok(LaunchState::Queued))
        .unwrap();
    let retry = startup.retry.get().unwrap();
    assert!(startup.wait_for_first_key.get());
    assert!(startup.connect(&endpoint).is_err());
    assert!(!startup.wait_for_first_key.get());
    startup.warm(&endpoint).unwrap();
    assert!(startup.connect(&endpoint).is_err());
    assert_eq!(startup.retry.get(), Some(retry));
    assert!(!startup.wait_for_first_key.get());
}

#[test]
fn inaccessible_engine_marker_does_not_repeat_probes_on_each_key() {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Security::*;

    let dir = tempfile::tempdir().unwrap();
    let endpoint = Endpoint::installed(dir.path().join("xhim-engine.exe")).unwrap();
    let marker = endpoint.claim_engine().unwrap().unwrap();
    let warmed = Startup::default();
    warmed
        .attempt(Instant::now(), Trigger::Warm, || Ok(LaunchState::Queued))
        .unwrap();

    // Restrict only this test's temporary mutex. It disappears with the handle.
    unsafe {
        let mut acl = ACL::default();
        let mut descriptor = SECURITY_DESCRIPTOR::default();
        let sd = PSECURITY_DESCRIPTOR((&raw mut descriptor).cast());
        InitializeAcl(&mut acl, size_of::<ACL>() as u32, ACL_REVISION).unwrap();
        InitializeSecurityDescriptor(sd, 1).unwrap();
        SetSecurityDescriptorDacl(sd, true, Some(&acl), false).unwrap();
        // Production handles only have SYNCHRONIZE. Request WRITE_DAC for
        // this test's private marker without changing production access.
        let process = GetCurrentProcess();
        let mut editor = HANDLE::default();
        DuplicateHandle(
            process,
            HANDLE(marker.as_raw_handle()),
            process,
            &mut editor,
            windows::Win32::Storage::FileSystem::WRITE_DAC.0,
            false,
            DUPLICATE_HANDLE_OPTIONS::default(),
        )
        .unwrap();
        let result = SetKernelObjectSecurity(editor, DACL_SECURITY_INFORMATION, sd);
        CloseHandle(editor).unwrap();
        result.unwrap();
    }
    // The warm client fails in starting(), the cold one in claim_launch().
    for startup in [warmed, Startup::default()] {
        let error = startup.connect(&endpoint).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        let retry = startup.retry.get().unwrap();
        assert!(!startup.wait_for_first_key.get());
        startup.warm(&endpoint).unwrap();
        let error = startup.connect(&endpoint).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(startup.retry.get(), Some(retry));
    }
}
