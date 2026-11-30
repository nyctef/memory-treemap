//! Groups a snapshot into category -> app -> process, and derives the system (non-process) tiles.

use crate::collect::{Proc, Snapshot};
use regex::Regex;
use std::collections::HashMap;

pub const MB: f64 = 1048576.0;
pub const GB: f64 = 1073741824.0;
pub const MCN: &str = "Memory Compression";

pub fn fmt(b: u64) -> String {
    let b = b as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{} MB", (b / MB + 0.5).floor())
    } else {
        format!("{} KB", (b / 1024.0 + 0.5).floor())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    /// Private working set + each app's own shared pages (adds up to physical RAM).
    Private,
    /// Full working set (shared pages counted in every process that maps them).
    Full,
}

pub struct Cat {
    pub key: &'static str,
    /// index into the palette's series colours
    pub color: usize,
    pub dark_ink: bool,
    pub apps: Vec<App>,
    pub pv: u64,
    pub ws: u64,
    pub sh_own: u64,
}

pub struct App {
    pub name: String,
    pub procs: Vec<Proc>,
    pub pv: u64,
    pub ws: u64,
    pub sh_file: u64,
    pub sh_anon: u64,
    pub sh_own: u64,
    pub sh_files: Vec<(String, u64)>,
    pub scanned: usize,
}

impl App {
    pub fn val(&self, mode: Mode) -> u64 {
        match mode {
            Mode::Private => self.pv + self.sh_own,
            Mode::Full => self.ws,
        }
    }
}
impl Cat {
    pub fn val(&self, mode: Mode) -> u64 {
        match mode {
            Mode::Private => self.pv + self.sh_own,
            Mode::Full => self.ws,
        }
    }
}
impl Proc {
    pub fn val(&self, mode: Mode) -> u64 {
        match mode {
            Mode::Private => self.pv,
            Mode::Full => self.ws,
        }
    }
    pub fn shareable(&self) -> u64 {
        self.ws.saturating_sub(self.pv)
    }
    /// svchost etc.: label by hosted service(s)
    pub fn svc_label(&self) -> Option<String> {
        match self.services.len() {
            0 => None,
            1 => Some(self.services[0].1.clone()),
            n => Some(format!("{} +{}", self.services[0].1, n - 1)),
        }
    }
}

/// One estimated source of compressed memory.
pub struct McKid {
    /// (category index, app index) or None for the "other apps" bucket
    pub app: Option<(usize, usize)>,
    pub other: usize,
    pub off: u64,
    pub v: f64,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Neutral {
    Shared,
    Unattr,
    Npool,
    Ppool,
    Cache,
    Code,
    Modified,
    Standby,
    Free,
}

pub struct Sys {
    pub key: &'static str,
    pub v: u64,
    pub fill: Neutral,
    pub hatch: bool,
    pub light_ink: bool, // text colour: palette "kernel ink" instead of normal ink
    pub only_private: bool,
    pub avail: bool,
    pub desc: String,
    pub extra: Vec<(String, u64, usize)>,
    pub kids: Vec<Sys>,
}

pub struct Model {
    pub time: String,
    pub total: u64,
    pub cats: Vec<Cat>,
    pub sys: Vec<Sys>,
    pub mc_total: u64,
    pub mc_kids: Vec<McKid>,
    pub n_procs: usize,
}

struct CatDef {
    key: &'static str,
    dark_ink: bool,
    re: &'static str,
}

const CATS: [CatDef; 8] = [
    CatDef { key: "Browsers & web views", dark_ink: false, re: r"^(chrome|msedge|msedgewebview2|firefox|brave|opera)$" },
    CatDef { key: "Comms & Office", dark_ink: false, re: r"^(slack|zoom.*|outlook|winword|excel|powerpnt|onenote|officeclicktorun|ms-teams|teams|phoneexperiencehost|msrdc|crossdeviceresume)$" },
    CatDef { key: "Dev tools & terminals", dark_ink: false, re: r"^(jetbrains.*|idea64|rider64|code|devenv|claude|pwsh|powershell|windowsterminal|openconsole|conhost|bash|node|git|python.*|ssms|sqlservr|docker.*|redgate.*)$" },
    CatDef { key: "WSL & virtualisation", dark_ink: true, re: r"^(vmmem.*|wsl.*|vmms|vmwp|vmcompute)$" },
    CatDef { key: "Security & management", dark_ink: true, re: r"^(msmpeng|mssense|sense.*|mp.*service|nissrv|microsoft\.management.*|ccmexec|scnotification|duo desktop|securityhealth.*|cryptoservice|aomhost64|ctes.*|cthwiprvservice|ctgeosvc|abtsngsvc|lsass|mit kerberos|cpthost|tracsrvwrapper)$" },
    CatDef { key: "Vendor utilities", dark_ink: false, re: r"^(dell\..*|serviceshell|lghub.*|waves.*|rtk.*|intel.*|igfx.*|powertoys.*|lms|presentmonservice|epwd|autoupdateservice)$" },
    CatDef { key: "Apps & media", dark_ink: false, re: r"^(spotify|steam.*|copilotapp.*|onedrive.*|filesynchelper|googleime.*|microsoft\.cmdpal.*)$" },
    CatDef { key: "Windows & other", dark_ink: false, re: r".*" },
];

impl Model {
    pub fn build(s: &Snapshot) -> Model {
        let m = &s.mem;
        let res: Vec<Regex> = CATS.iter().map(|c| Regex::new(&format!("(?i){}", c.re)).unwrap()).collect();
        let mut cats: Vec<Cat> = CATS
            .iter()
            .enumerate()
            .map(|(i, c)| Cat { key: c.key, color: i, dark_ink: c.dark_ink, apps: vec![], pv: 0, ws: 0, sh_own: 0 })
            .collect();

        // app grouping is case-insensitive, like the shared-page scan
        let mut idx: HashMap<String, (usize, usize)> = HashMap::new();
        let procs: Vec<&Proc> = s.procs.iter().filter(|p| p.ws > 0).collect();
        for p in &procs {
            let key = p.name.to_lowercase();
            let (ci, ai) = *idx.entry(key.clone()).or_insert_with(|| {
                let ci = res.iter().position(|r| r.is_match(&p.name)).unwrap();
                let sh = s.shared_apps.get(&key);
                cats[ci].apps.push(App {
                    name: p.name.clone(),
                    procs: vec![],
                    pv: 0,
                    ws: 0,
                    sh_file: sh.map_or(0, |x| x.file),
                    sh_anon: sh.map_or(0, |x| x.anon),
                    sh_own: sh.map_or(0, |x| x.file + x.anon),
                    sh_files: sh.map_or(vec![], |x| x.files.clone()),
                    scanned: 0,
                });
                (ci, cats[ci].apps.len() - 1)
            });
            let a = &mut cats[ci].apps[ai];
            a.pv += p.pv;
            a.ws += p.ws;
            if s.scanned.contains(&p.id) {
                a.scanned += 1;
            }
            a.procs.push((*p).clone());
        }
        for c in &mut cats {
            c.pv = c.apps.iter().map(|a| a.pv).sum();
            c.ws = c.apps.iter().map(|a| a.ws).sum();
            c.sh_own = c.apps.iter().map(|a| a.sh_own).sum();
        }

        let in_use = m.total.saturating_sub(m.avail);
        let proc_priv: u64 = procs.iter().map(|p| p.pv).sum();
        let app_shared: u64 = cats.iter().map(|c| c.sh_own).sum();
        let kernel = m.npool + m.ppool + m.cache + m.code + m.drv;
        let unattr = in_use.saturating_sub(proc_priv + app_shared + s.cross + kernel + m.modified);
        let standby = m.avail.saturating_sub(m.free);

        // Memory Compression: Windows doesn't expose which process each compressed page belongs to.
        // Estimate: split the store in proportion to each app's committed-but-not-resident private memory
        // (commit - private working set), which is where trimmed (compressed or paged-out) pages show up.
        let mc_proc = procs.iter().find(|p| p.name == MCN);
        let mc_total = mc_proc.map_or(0, |p| p.pv);
        let skip = Regex::new(r"(?i)^(memory compression|registry|secure system|system|vmmem.*)$").unwrap();
        let mut mc_kids = vec![];
        if mc_proc.is_some() {
            let mut off: Vec<((usize, usize), u64)> = vec![];
            for (ci, c) in cats.iter().enumerate() {
                for (ai, a) in c.apps.iter().enumerate() {
                    if skip.is_match(&a.name) {
                        continue;
                    }
                    let o: u64 = a.procs.iter().map(|p| p.cm.saturating_sub(p.pv)).sum();
                    if o > 0 {
                        off.push(((ci, ai), o));
                    }
                }
            }
            off.sort_by(|a, b| b.1.cmp(&a.1));
            let tot: u64 = off.iter().map(|x| x.1).sum();
            if tot > 0 {
                let v = |o: u64| mc_total as f64 * o as f64 / tot as f64;
                for (k, o) in off.iter().take(14) {
                    mc_kids.push(McKid { app: Some(*k), other: 0, off: *o, v: v(*o) });
                }
                if off.len() > 14 {
                    let rest: u64 = off[14..].iter().map(|x| x.1).sum();
                    mc_kids.push(McKid { app: None, other: off.len() - 14, off: rest, v: v(rest) });
                }
            }
        }

        let leaf = |key: &'static str, v: u64, fill: Neutral, light_ink: bool, desc: String| Sys {
            key, v, fill, hatch: false, light_ink, only_private: false, avail: false, desc, extra: vec![], kids: vec![],
        };
        let sys = vec![
            Sys {
                hatch: true,
                only_private: true,
                extra: s.cross_files.clone(),
                ..leaf("Shared across apps", s.cross, Neutral::Shared, false,
                    "File-backed pages (mostly system DLLs) mapped by processes of more than one app, counted once.".into())
            },
            Sys {
                only_private: true,
                ..leaf("Unattributed", unattr, Neutral::Unattr, false, format!(
                    "In-use RAM not accounted for by anything above: shared memory of the {} processes that couldn't be inspected (services and elevated processes; run as administrator to cover more), page tables and other kernel overhead. Computed as in-use \u{2212} everything else.",
                    s.failed))
            },
            Sys {
                kids: vec![
                    leaf("Non-paged pool", m.npool, Neutral::Npool, true,
                        "Kernel and driver allocations that must stay in RAM and can never be paged out. Same as Task Manager\u{2019}s \u{201c}Non-paged pool\u{201d}. High values usually come from security, network or virtualisation drivers.".into()),
                    leaf("Paged pool", m.ppool, Neutral::Ppool, true, format!(
                        "Resident part of the kernel\u{2019}s pageable pool (registry, file-system metadata, object tables). Task Manager\u{2019}s \u{201c}Paged pool\u{201d} ({}) also includes the part currently in the page file.",
                        fmt(if m.ppool_total > 0 { m.ppool_total } else { m.ppool }))),
                    leaf("System file cache", m.cache, Neutral::Cache, false,
                        "The file cache\u{2019}s active working set: file data and file-system metadata (e.g. the NTFS MFT) in active use. Counted as in use but reclaimable: under memory pressure Windows trims it to the standby list (dirty pages via the modified list), where it becomes available. Freeing it costs re-reads, not data.".into()),
                    leaf("Kernel code & drivers", m.code + m.drv, Neutral::Code, true,
                        format!("Resident pageable kernel code {} and driver code {}.", fmt(m.code), fmt(m.drv))),
                ],
                ..leaf("Kernel", kernel, Neutral::Npool, false, String::new())
            },
            leaf("Modified", m.modified, Neutral::Modified, false,
                "Dirty pages trimmed from processes, waiting to be written to disk. Counted as in use.".into()),
            Sys {
                avail: true,
                ..leaf("Standby cache", standby, Neutral::Standby, false,
                    "Cached file and process pages that can be reused instantly. Counted as available.".into())
            },
            Sys {
                avail: true,
                ..leaf("Free", m.free, Neutral::Free, false, "Zeroed/free pages, not holding anything.".into())
            },
        ];

        Model { time: s.time.clone(), total: m.total, cats, sys, mc_total, mc_kids, n_procs: procs.len() }
    }
}
