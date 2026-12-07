fn main() {
    omale_ui_build::build_if_feature("ui", || {
        omale_ui_build::build_surfaces("ui", &["user", "operator"]);
    });
}
