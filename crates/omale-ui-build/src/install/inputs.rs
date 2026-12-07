use std::path::{Path, PathBuf};

/// Tests (`vitest.config.*`, `test/`) are left out: they are not the build's.
/// A config file created after the last build is seen once anything else
/// reruns it.
pub fn ui_inputs(ui: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = ["src", "public", "index.html", "package.json"]
        .iter()
        .map(|f| ui.join(f))
        .filter(|p| p.exists())
        .collect();
    let config = |name: &str| {
        name.starts_with("vite.config.")
            || (name.starts_with("tsconfig") && name.ends_with(".json"))
            || (name.starts_with("tailwind") && name.contains(".config."))
            || name.starts_with("postcss.config.")
            || name.starts_with(".postcssrc")
            || name == ".browserslistrc"
            || name == ".env"
            || name.starts_with(".env.")
    };
    if let Ok(entries) = std::fs::read_dir(ui) {
        let mut configs: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .filter(|e| e.file_name().to_str().is_some_and(config))
            .map(|e| e.path())
            .collect();
        configs.sort();
        out.extend(configs);
    }
    out
}

/// `ui` itself when no ancestor holds `pnpm-workspace.yaml`.
pub fn workspace_root(ui: &Path) -> PathBuf {
    ui.ancestors()
        .find(|d| d.join("pnpm-workspace.yaml").is_file())
        .unwrap_or(ui)
        .to_path_buf()
}

/// `link:` / `file:` dependencies consumed as source: their files are this
/// build's inputs too. Missing targets are left out.
pub fn source_dependencies(ui: &Path) -> Vec<PathBuf> {
    link_targets(ui)
        .into_iter()
        .filter(|p| p.exists())
        .collect()
}

/// A missing target (e.g. `.deps/<upstream>` not linked yet, or wiped) makes
/// an install due, which links the upstreams first.
pub fn links_missing(ui: &Path) -> bool {
    link_targets(ui).iter().any(|p| !p.exists())
}

/// A plain string scan of package.json, to keep a JSON parser out of every
/// build script.
fn link_targets(ui: &Path) -> Vec<PathBuf> {
    let Ok(pkg) = std::fs::read_to_string(ui.join("package.json")) else {
        return Vec::new();
    };
    pkg.split('"')
        .filter_map(|s| s.strip_prefix("link:").or_else(|| s.strip_prefix("file:")))
        .map(|rel| ui.join(rel))
        .collect()
}
