//! cachecheck — find pipeline caches that never commit, and the stutter that never warms up.
//!
//! vkd3d-proton writes its pipeline cache through two files:
//!
//!     vkd3d-proton.cache.write   staging buffer, grows during play
//!     vkd3d-proton.cache         committed cache, read at launch
//!
//! On a clean exit the staging buffer is merged into the committed cache. When that merge does not happen,
//! the staging file is orphaned, the next session reads the old cache, and every pipeline is rebuilt from
//! nothing — every session, forever. Average FPS stays fine. Frametimes are flat except for spikes. The
//! kernel log is clean, because nothing is broken.
//!
//! The tell is simple: **a `.write` that is newer than its `.cache` means the merge never ran.**
//!
//! This tool finds those pairs across every Steam library it can locate and says which ones are in that
//! state. It reads only; `--repair` is opt-in and touches nothing else.
//!
//! No dependencies, std only.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Where Steam libraries conventionally live. Every `libraryfolders.vdf` found is also followed, so a
/// library on another drive is discovered without configuration.
fn candidate_roots() -> Vec<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home".into());
    let h = Path::new(&home);
    let mut v = vec![
        h.join(".steam/steam"),
        h.join(".local/share/Steam"),
        h.join(".steam/root"),
        h.join("Games"),
        h.join("Games/Steam"),
        h.join("Steam"),
    ];
    // Follow libraryfolders.vdf if it exists — this is how a second drive is found.
    for base in v.clone() {
        let vdf = base.join("steamapps/libraryfolders.vdf");
        if let Ok(text) = fs::read_to_string(&vdf) {
            for line in text.lines() {
                if let Some(idx) = line.find("\"path\"") {
                    if let Some(start) = line[idx..].find('"').map(|i| i + idx) {
                        let rest = &line[start + 1..];
                        if let Some(end) = rest.find('"') {
                            let p = rest[..end].to_string();
                            if !p.is_empty() {
                                v.push(PathBuf::from(p));
                            }
                        }
                    }
                }
            }
        }
    }
    v.sort();
    v.dedup();
    v.retain(|p| p.exists());
    v
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    Healthy,
    NeverCommitted,
    Orphaned,      // a .write with no .cache at all
    MissingCommitted,
}

#[derive(Debug)]
struct CachePair {
    game: String,
    kind: &'static str,
    committed: Option<(u64, SystemTime)>,
    staging: Option<(u64, SystemTime)>,
    committed_path: Option<PathBuf>,
    staging_path: Option<PathBuf>,
    state: State,
}

impl fmt::Display for CachePair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let age = |t: &SystemTime| -> String {
            match SystemTime::now().duration_since(*t) {
                Ok(d) => human_age(d),
                Err(_) => "future".into(),
            }
        };
        let c = match &self.committed {
            Some((sz, t)) => format!("{:>9} bytes, {} old", sz, age(t)),
            None => "        absent          ".to_string(),
        };
        let s = match &self.staging {
            Some((sz, t)) => format!("{:>9} bytes, {} old", sz, age(t)),
            None => "        absent          ".to_string(),
        };
        let tag = match self.state {
            State::Healthy => "ok    ",
            State::NeverCommitted => "BROKEN",
            State::Orphaned => "ORPHAN",
            State::MissingCommitted => "ODD   ",
        };
        write!(f, "  [{}] {:<28} {:<22} cache: {}  write: {}", tag, self.kind, truncate(&self.game, 22), c, s)
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n.saturating_sub(1)).collect::<String>() + "…" }
}

fn human_age(d: Duration) -> String {
    let secs = d.as_secs();
    if secs < 3600 { format!("{}m", secs / 60) }
    else if secs < 86_400 { format!("{}h", secs / 3600) }
    else { format!("{}d", secs / 86_400) }
}

fn meta(p: &Path) -> Option<(u64, SystemTime)> {
    let m = fs::metadata(p).ok()?;
    if !m.is_file() { return None; }
    Some((m.len(), m.modified().unwrap_or(SystemTime::UNIX_EPOCH)))
}

/// Classify a cache pair. The rule, stated once: if the staging file is newer than the committed file,
/// the merge did not run after the last session that wrote the staging file.
fn classify(c: Option<(u64, SystemTime)>, s: Option<(u64, SystemTime)>) -> State {
    match (c, s) {
        (Some((_, ct)), Some((_, st))) => {
            if st > ct { State::NeverCommitted } else { State::Healthy }
        }
        (Some(_), None) => State::Healthy,
        (None, Some(_)) => State::Orphaned,
        (None, None) => State::MissingCommitted,
    }
}

const KINDS: [(&str, &str); 3] = [
    ("vkd3d-proton.cache", "vkd3d-proton (D3D12)"),
    ("dxvk-cache", "DXVK (D3D11)"),
    ("fozpipelines", "Steam fossilize (Vulkan)"),
];

fn scan(dir: &Path, game: &str, out: &mut Vec<CachePair>, depth: usize) {
    if depth > 2 { return; }
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut subdirs = Vec::new();
    for e in entries.flatten() {
        let path = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if path.is_dir() {
            subdirs.push(path);
            continue;
        }
        for (kind, label) in KINDS {
            let staging_name = format!("{}.write", kind);
            if name == kind || name == staging_name {
                // record once per (game, kind)
                let key_idx = out.iter().position(|p| p.game == game && p.kind == label);
                let idx = match key_idx {
                    Some(i) => i,
                    None => {
                        out.push(CachePair { game: game.to_string(), kind: label,
                                             committed: None, staging: None,
                                             committed_path: None, staging_path: None,
                                             state: State::MissingCommitted });
                        out.len() - 1
                    }
                };
                if name == kind {
                    out[idx].committed = meta(&path);
                    out[idx].committed_path = Some(path.clone());
                } else {
                    out[idx].staging = meta(&path);
                    out[idx].staging_path = Some(path.clone());
                }
                out[idx].state = classify(out[idx].committed, out[idx].staging);
            }
        }
    }
    // recurse into subdirectories, because some games nest their prefix
    for d in subdirs {
        scan(&d, game, out, depth + 1);
    }
}

fn discover_games(root: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let common = root.join("steamapps/common");
    if let Ok(entries) = fs::read_dir(&common) {
        for e in entries.flatten() {
            if e.path().is_dir() {
                out.push((e.file_name().to_string_lossy().to_string(), e.path()));
            }
        }
    }
    out
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // ★ TWO KEYS, ON PURPOSE. `--repair` alone must never write to someone's game directory — a person
    // typing it to see what would happen should not lose their cache. It takes `--repair --yes` to act.
    // I learned this by running `--repair` as a test on a real install and renaming four files, two of
    // which had nothing to do with the cache.
    let want_repair = args.iter().any(|a| a == "--repair");
    let confirmed = args.iter().any(|a| a == "--yes");
    let repair = want_repair && confirmed;
    let quiet = args.iter().any(|a| a == "--quiet");

    println!("cachecheck — pipeline caches that never commit\n");

    let roots = candidate_roots();
    if roots.is_empty() {
        println!("No Steam libraries found. Looked for .steam/steam, .local/share/Steam and libraryfolders.vdf.");
        return;
    }
    if !quiet {
        println!("Libraries:");
        for r in &roots { println!("  {}", r.display()); }
        println!();
    }

    let mut pairs: Vec<CachePair> = Vec::new();
    let mut seen_games: BTreeMap<String, ()> = BTreeMap::new();
    for root in &roots {
        for (game, dir) in discover_games(root) {
            if seen_games.insert(game.clone(), ()).is_some() { continue; }
            scan(&dir, &game, &mut pairs, 0);
        }
    }

    if pairs.is_empty() {
        println!("Found no pipeline caches at all.");
        println!("That usually means the games have not been launched through Proton yet — the caches are");
        println!("created on first run. Launch one, exit it cleanly, and run this again.");
        return;
    }

    pairs.sort_by(|a, b| format!("{} {}", a.state_tag(), &a.game).cmp(&format!("{} {}", b.state_tag(), &b.game)));

    println!("CACHE PAIRS  ({} found)\n", pairs.len());
    for p in &pairs { println!("{}", p); }

    let broken: Vec<&CachePair> = pairs.iter().filter(|p| p.state == State::NeverCommitted).collect();
    let orphaned: Vec<&CachePair> = pairs.iter().filter(|p| p.state == State::Orphaned).collect();

    println!();
    if broken.is_empty() && orphaned.is_empty() {
        println!("Every cache pair is consistent. No fault found at this layer.");
        println!();
        println!("If you still have stutter that never warms up, this is not the cause and the honest next");
        println!("step is a frametime measurement, not another guess: `gamelog` style — median, p95, p99 and a");
        println!("stutter ratio from a real session, compared warm against cold.");
        return;
    }

    println!("WHAT THIS MEANS\n");
    if !broken.is_empty() {
        println!("{} cache(s) have a staging file NEWER than the committed one.", broken.len());
        println!("That means the merge on exit did not run, so the next session reads the old cache and");
        println!("rebuilds every pipeline from nothing. That is a stutter that never warms up, with a clean");
        println!("kernel log, because nothing is broken — the cache simply never lands.\n");
        println!("Check, in this order:");
        println!("  1. Did the game exit cleanly? A crash or a force-quit skips the merge. If the .write");
        println!("     timestamp matches your last force-quit, you have found it and nothing is wrong.");
        println!("  2. File-descriptor limit:  ulimit -Sn / ulimit -Hn");
        println!("     The merge has been reported failing against a low NOFILE. Try `ulimit -n 1048576`");
        println!("     in the shell that launches the game, then exit cleanly and re-run this.");
        println!("  3. Driver-version rejection: launch with VKD3D_DEBUG=warn and look for \"Cannot load");
        println!("     existing on-disk cache due to different driver version\".\n");
    }
    if !orphaned.is_empty() {
        println!("{} cache(s) have a staging file with NO committed cache at all.", orphaned.len());
        println!("First run that never completed, or a cache that was deleted and never rebuilt.\n");
    }

    if repair {
        println!("REPAIR — renaming, not deleting, so this is reversible\n");
        let mut done = 0;
        let mut failed = 0;
        for p in broken.iter().chain(orphaned.iter()) {
            for path in [p.committed_path.as_ref(), p.staging_path.as_ref()].into_iter().flatten() {
                if !path.exists() { continue; }
                let bak = path.with_extension(format!(
                    "{}.bak", path.extension().and_then(|e| e.to_str()).unwrap_or("cache")));
                match fs::rename(path, &bak) {
                    Ok(_) => {
                        println!("  {} — {}", p.game, bak.file_name().unwrap_or_default().to_string_lossy());
                        done += 1;
                    }
                    Err(e) => {
                        println!("  {} — FAILED on {}: {}", p.game,
                                 path.file_name().unwrap_or_default().to_string_lossy(), e);
                        failed += 1;
                    }
                }
            }
        }
        println!("\n  {} file(s) renamed to .bak, {} failed.", done, failed);
        println!("  Launch the game once and exit it cleanly, then re-run this. It should read `ok`.");
        println!("  If it does not, the merge is still failing and the cause is above, not in the cache.");
        println!("  To undo: rename the .bak files back.");
    } else if want_repair {
        println!("DRY RUN — `--repair` without `--yes` changes nothing.\n");
        for p in broken.iter().chain(orphaned.iter()) {
            for path in [p.committed_path.as_ref(), p.staging_path.as_ref()].into_iter().flatten() {
                if path.exists() {
                    println!("  would rename  {}", path.display());
                }
            }
        }
        println!("\n  Nothing has been changed. Add --yes to act: cachecheck --repair --yes");
        println!("  Only the two files named above are touched. To undo an actual repair, rename the .bak files back.");
    } else {
        println!("Nothing has been changed. Run with --repair to see the plan, or --repair --yes to act.");
    }
}

impl CachePair {
    fn state_tag(&self) -> u8 {
        match self.state {
            State::NeverCommitted => 0,
            State::Orphaned => 1,
            State::Healthy => 2,
            State::MissingCommitted => 3,
        }
    }
}
