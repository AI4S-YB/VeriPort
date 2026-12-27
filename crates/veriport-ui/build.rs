//! Windows：把图标和版本信息写进 veriport-ui.exe。gpui 用编号为 1 的图标作窗口和任务栏的图标，
//! 资源管理器的“属性 → 详细信息”里能看到版本。macOS 的图标由 scripts/macos-app.sh 放进应用包。

use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=icon/VeriPort.ico");
    let part = |name: &str| std::env::var(format!("CARGO_PKG_VERSION_{name}")).unwrap();
    let numbers = format!("{},{},{},0", part("MAJOR"), part("MINOR"), part("PATCH"));
    let version = env!("CARGO_PKG_VERSION");
    let script = format!(
        r#"1 ICON "VeriPort.ico"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "FileDescription", "VeriPort"
            VALUE "FileVersion", "{version}"
            VALUE "ProductName", "VeriPort"
            VALUE "ProductVersion", "{version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x409, 1200
    END
END
"#
    );
    let file = Path::new(&std::env::var("OUT_DIR").unwrap()).join("veriport-ui.rc");
    std::fs::write(&file, script).unwrap();
    embed_resource::compile(&file, embed_resource::ParamsIncludeDirs([Path::new("icon")])).manifest_required().unwrap();
}
