fn main() {
    // Rebuild native resources when the artwork changes. Without these inputs,
    // Cargo can reuse an old Windows .res while the web/RGBA icon is already new.
    for icon in ["icon.ico", "icon.icns", "icon.png", "icon.rgba"] {
        println!("cargo:rerun-if-changed=icons/{icon}");
    }
    tauri_build::build()
}
