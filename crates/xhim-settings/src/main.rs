#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use xhim_ipc::SettingsPage;

    let mut args = std::env::args_os().skip(1);
    let Some(page) = SettingsPage::from_argument(args.next().as_deref()) else {
        return Err("无法识别的设置页面".into());
    };
    if args.next().is_some() {
        return Err("设置参数过多".into());
    }
    xhim_settings::run(page)
}

#[cfg(not(windows))]
fn main() {
    eprintln!("请使用 Fcitx 5 配置工具设置行鹤输入法。");
}
