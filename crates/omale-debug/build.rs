fn main() {
    omale_ui_build::build_if_feature("ui", || {
        omale_ui_build::build_with("ui", |out| vec![format!("--outfile={out}/app.js")]);
    });
}
