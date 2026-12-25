fn main() {
    #[cfg(target_os = "linux")]
    {
        println!("cargo:rerun-if-changed=addon.cpp");
        let fcitx = pkg_config::Config::new()
            .atleast_version("5.1.7")
            .probe("Fcitx5Core")
            .expect("Install Fcitx5Core >= 5.1.7 development headers and pkg-config");
        cc::Build::new()
            .cpp(true)
            .std("c++20")
            .includes(fcitx.include_paths)
            .file("addon.cpp")
            .compile("xhim-addon");
        println!("cargo:rustc-cdylib-link-arg=-Wl,-z,defs");
    }
}
