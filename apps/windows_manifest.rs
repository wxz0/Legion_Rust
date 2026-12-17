pub fn embed(bin: &str, level: &str) {
    println!("cargo:rerun-if-changed=../windows_manifest.rs");
    println!("cargo:rerun-if-changed=../../assets/legion.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security><requestedPrivileges>
      <requestedExecutionLevel level="{level}" uiAccess="false" />
    </requestedPrivileges></security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application><supportedOS Id="{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}" /></application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
</assembly>
"#
    );
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let target = std::env::var("TARGET").unwrap();
    let script = out.join("legion.rc");
    std::fs::copy("../../assets/legion.ico", out.join("legion.ico"))
        .expect("copy the Windows executable icon");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let path = out.join("legion.manifest");
        std::fs::write(&path, manifest).expect("write the Windows executable manifest");
        std::fs::write(&script, "1 ICON \"legion.ico\"\n")
            .expect("write the Windows icon resource script");
        let status = find_msvc_tools::find(&target, "rc.exe")
            .unwrap_or_else(|| std::process::Command::new("rc.exe"))
            .current_dir(&out)
            .args(["/nologo", "/folegion.res", "legion.rc"])
            .status()
            .expect("start the Windows SDK resource compiler");
        assert!(
            status.success(),
            "could not compile the Windows icon resource"
        );
        println!(
            "cargo:rustc-link-arg-bin={bin}={}",
            out.join("legion.res").display()
        );
        println!("cargo:rustc-link-arg-bin={bin}=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bin={bin}=/MANIFESTUAC:NO");
        println!(
            "cargo:rustc-link-arg-bin={bin}=/MANIFESTINPUT:{}",
            path.display()
        );
    } else {
        let path = out.join("legion-resources.o");
        std::fs::write(out.join("legion.manifest"), manifest).unwrap();
        std::fs::write(&script, "1 24 \"legion.manifest\"\n1 ICON \"legion.ico\"\n").unwrap();
        let tool = std::env::var_os("WINDRES").unwrap_or_else(|| {
            format!("{}-w64-mingw32-windres", target.split('-').next().unwrap()).into()
        });
        let status = std::process::Command::new(tool)
            .current_dir(&out)
            .args(["legion.rc", "-O", "coff", "-o", "legion-resources.o"])
            .status()
            .expect("start windres to embed the Windows resources");
        assert!(status.success(), "could not compile Windows resources");
        println!("cargo:rustc-link-arg-bin={bin}={}", path.display());
    }
}
