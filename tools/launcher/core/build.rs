//! The hub's page (src/share/dist, built by build/web.sh): a table of every file in it, embedded with include_bytes!,
//! for share/server.rs to serve (`$OUT_DIR/web_files.rs`). And the version this build is (X86SIM_GIT_VERSION): the
//! release tag it is on or follows, from git (`git describe --tags`: 0.12.9, or 0.12.9-24-ga0a94e08 past it, with
//! -dirty for uncommitted changes); without git, the crate's version.
use std::path::{Path, PathBuf};

/// Every file under `dir` but dotfiles, sorted: (its path from `base`, its real path)
fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir).map(|r| r.flatten().collect()).unwrap_or_default();
    entries.sort_by_key(|e| e.path());
    for e in entries {
        let p = e.path();
        if p.is_dir() {
            walk(base, &p, out);
        } else if let Ok(rel) = p.strip_prefix(base) {
            let rel = rel.to_string_lossy().replace('\\', "/");
            if !rel.starts_with('.') {
                out.push((rel, p.canonicalize().unwrap_or(p)));
            }
        }
    }
}

/// The checkout's version from git, and what to watch for it to change (HEAD, the branch's ref, the tags)
fn git_version(manifest: &Path) -> Option<String> {
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").args(args).current_dir(manifest).output().ok()?;
        o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|s| !s.is_empty())
    };
    let v = git(&["describe", "--tags", "--dirty", "--match", "v[0-9]*"])?;
    if let (Some(dir), Some(common)) = (git(&["rev-parse", "--absolute-git-dir"]), git(&["rev-parse", "--path-format=absolute", "--git-common-dir"])) {
        println!("cargo:rerun-if-changed={dir}/HEAD");
        println!("cargo:rerun-if-changed={dir}/index");
        println!("cargo:rerun-if-changed={common}/packed-refs");
        println!("cargo:rerun-if-changed={common}/refs/tags");
        if let Some(r) = git(&["symbolic-ref", "-q", "HEAD"]) {
            println!("cargo:rerun-if-changed={common}/{r}");
        }
    }
    Some(v.trim_start_matches('v').to_string())
}

fn main() {
    // Worktrees sharing a target directory can reuse the same compiled build script.
    // Read the checkout Cargo is building now, not the one that compiled the script.
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    println!("cargo:rerun-if-env-changed=X86SIM_GIT_VERSION");
    let v = std::env::var("X86SIM_GIT_VERSION")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| git_version(&manifest))
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    println!("cargo:rustc-env=X86SIM_GIT_VERSION={v}");
    let dist = manifest.join("src/share/dist");
    println!("cargo:rerun-if-changed={}", dist.display());
    let mut files = vec![];
    walk(&dist, &dist, &mut files);
    let mut table = String::from("pub static WEB_FILES: &[(&str, &[u8])] = &[\n");
    for (rel, p) in &files {
        println!("cargo:rerun-if-changed={}", p.display());
        table.push_str(&format!("    (\"/{rel}\", include_bytes!({:?})),\n", p.to_string_lossy()));
    }
    table.push_str("];\n");
    std::fs::write(Path::new(&std::env::var("OUT_DIR").unwrap()).join("web_files.rs"), table).unwrap();
}
