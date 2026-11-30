//! Collects a memory snapshot: WMI perf counters + per-process shared-page scan.

use crate::wsscan;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use wmi::{Variant, WMIConnection};

#[derive(Default, Clone)]
pub struct Mem {
    pub total: u64,
    pub avail: u64,
    pub free: u64,
    pub npool: u64,
    pub ppool: u64,
    pub cache: u64,
    pub code: u64,
    pub drv: u64,
    pub ppool_total: u64,
    pub modified: u64,
}

#[derive(Clone)]
pub struct Proc {
    pub name: String,
    pub id: u32,
    /// full working set (private + shareable)
    pub ws: u64,
    /// private working set (what Task Manager shows)
    pub pv: u64,
    /// commit charge (private bytes)
    pub cm: u64,
    /// Chromium/Electron process role, if any
    pub role: Option<String>,
    /// services hosted by this process: (name, display name)
    pub services: Vec<(String, String)>,
}

#[derive(Default, Clone)]
pub struct SharedApp {
    pub file: u64,
    pub anon: u64,
    /// largest shared files: (leaf name, bytes)
    pub files: Vec<(String, u64)>,
}

#[derive(Clone)]
pub struct Snapshot {
    pub time: String,
    pub mem: Mem,
    pub procs: Vec<Proc>,
    /// keyed by lower-case app name
    pub shared_apps: HashMap<String, SharedApp>,
    pub cross: u64,
    /// (leaf name, bytes, number of apps mapping it)
    pub cross_files: Vec<(String, u64, usize)>,
    pub scanned: HashSet<u32>,
    pub failed: usize,
}

type Row = HashMap<String, Variant>;

fn num(row: &Row, key: &str) -> u64 {
    match row.get(key) {
        Some(Variant::String(s)) => s.trim().parse().unwrap_or(0),
        Some(Variant::UI8(v)) => *v,
        Some(Variant::UI4(v)) => *v as u64,
        Some(Variant::UI2(v)) => *v as u64,
        Some(Variant::UI1(v)) => *v as u64,
        Some(Variant::I8(v)) => (*v).max(0) as u64,
        Some(Variant::I4(v)) => (*v).max(0) as u64,
        _ => 0,
    }
}

fn text(row: &Row, key: &str) -> Option<String> {
    match row.get(key) {
        Some(Variant::String(s)) => Some(s.clone()),
        _ => None,
    }
}

fn leaf(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_string()
}

fn top_files(d: &HashMap<String, u64>, n: usize) -> Vec<(String, u64)> {
    let mut v: Vec<_> = d.iter().collect();
    v.sort_by(|a, b| b.1.cmp(a.1));
    v.into_iter().take(n).map(|(k, p)| (leaf(k), p * PAGE)).collect()
}

const PAGE: u64 = 4096;

pub fn collect() -> Result<Snapshot, String> {
    let e = |e: wmi::WMIError| format!("WMI query failed: {e}");
    let wmi = WMIConnection::new().map_err(e)?;

    let os: Vec<Row> = wmi.raw_query("SELECT TotalVisibleMemorySize FROM Win32_OperatingSystem").map_err(e)?;
    let mem: Vec<Row> = wmi
        .raw_query(
            "SELECT AvailableBytes, FreeAndZeroPageListBytes, PoolNonpagedBytes, PoolPagedResidentBytes, \
             SystemCacheResidentBytes, SystemCodeResidentBytes, SystemDriverResidentBytes, PoolPagedBytes, \
             ModifiedPageListBytes FROM Win32_PerfRawData_PerfOS_Memory",
        )
        .map_err(e)?;
    let (os, mem) = (os.first().ok_or("no OS row")?, mem.first().ok_or("no memory counters")?);
    let mem = Mem {
        total: num(os, "TotalVisibleMemorySize") * 1024,
        avail: num(mem, "AvailableBytes"),
        free: num(mem, "FreeAndZeroPageListBytes"),
        npool: num(mem, "PoolNonpagedBytes"),
        ppool: num(mem, "PoolPagedResidentBytes"),
        cache: num(mem, "SystemCacheResidentBytes"),
        code: num(mem, "SystemCodeResidentBytes"),
        drv: num(mem, "SystemDriverResidentBytes"),
        ppool_total: num(mem, "PoolPagedBytes"),
        modified: num(mem, "ModifiedPageListBytes"),
    };

    // Process names, and Chromium/Electron roles from --type= on the command line (only the role is kept).
    let type_re = Regex::new(r"--type=([\w-]+)").unwrap();
    let sub_re = Regex::new(r"--utility-sub-type=(\w+)\.").unwrap();
    let mut names: HashMap<u32, String> = HashMap::new();
    let mut roles: HashMap<u32, String> = HashMap::new();
    let plist: Vec<Row> = wmi.raw_query("SELECT Name, ProcessId, CommandLine FROM Win32_Process").map_err(e)?;
    for r in &plist {
        let id = num(r, "ProcessId") as u32;
        if let Some(n) = text(r, "Name") {
            let n = if n.len() > 4 && n[n.len() - 4..].eq_ignore_ascii_case(".exe") { n[..n.len() - 4].to_string() } else { n };
            names.insert(id, n);
        }
        if let Some(cl) = text(r, "CommandLine") {
            if let Some(c) = type_re.captures(&cl) {
                let mut t = c[1].to_string();
                if t == "utility" {
                    if let Some(s) = sub_re.captures(&cl) {
                        t = format!("utility: {}", &s[1]);
                    }
                } else if t == "renderer" && cl.contains("--extension-process") {
                    t = "extension".into();
                }
                roles.insert(id, t);
            }
        }
    }

    // Services hosted by each process (used to name svchost instances)
    let mut svc: HashMap<u32, Vec<(String, String)>> = HashMap::new();
    let services: Vec<Row> = wmi.raw_query("SELECT Name, DisplayName, ProcessId FROM Win32_Service WHERE ProcessId <> 0").map_err(e)?;
    for r in &services {
        svc.entry(num(r, "ProcessId") as u32)
            .or_default()
            .push((text(r, "Name").unwrap_or_default(), text(r, "DisplayName").unwrap_or_default()));
    }

    let perf: Vec<Row> = wmi
        .raw_query("SELECT Name, IDProcess, WorkingSet, WorkingSetPrivate, PrivateBytes FROM Win32_PerfRawData_PerfProc_Process")
        .map_err(e)?;
    let inst_re = Regex::new(r"#\d+$").unwrap();
    let mut procs = Vec::new();
    for r in &perf {
        let id = num(r, "IDProcess") as u32;
        let inst = text(r, "Name").unwrap_or_default();
        if id == 0 || inst == "_Total" {
            continue;
        }
        let name = names.get(&id).cloned().unwrap_or_else(|| inst_re.replace(&inst, "").into_owned());
        procs.push(Proc {
            name,
            id,
            ws: num(r, "WorkingSet"),
            pv: num(r, "WorkingSetPrivate"),
            cm: num(r, "PrivateBytes"),
            role: roles.get(&id).cloned(),
            services: svc.remove(&id).unwrap_or_default(),
        });
    }

    // Page-level shared-memory attribution (see wsscan.rs). Processes we can't open are skipped.
    let scan_list: Vec<(u32, String)> = names.iter().filter(|(id, _)| **id != 0).map(|(id, n)| (*id, n.clone())).collect();
    let scan = wsscan::scan(&scan_list);
    let mut shared_apps: HashMap<String, SharedApp> = HashMap::new();
    for app in scan.app_file_pages.keys().chain(scan.app_anon_pss.keys()) {
        shared_apps.entry(app.clone()).or_insert_with(|| SharedApp {
            file: scan.app_file_pages.get(app).copied().unwrap_or(0) * PAGE,
            anon: (scan.app_anon_pss.get(app).copied().unwrap_or(0.0) * PAGE as f64) as u64,
            files: scan.app_files.get(app).map(|d| top_files(d, 6)).unwrap_or_default(),
        });
    }
    let mut cross: Vec<_> = scan.cross_files.iter().collect();
    cross.sort_by(|a, b| b.1.cmp(a.1));
    let cross_files = cross
        .into_iter()
        .take(10)
        .map(|(k, p)| (leaf(k), p * PAGE, scan.cross_file_apps.get(k).copied().unwrap_or(0)))
        .collect();

    Ok(Snapshot {
        time: chrono::Local::now().format("%d %b %Y %H:%M:%S").to_string(),
        mem,
        procs,
        shared_apps,
        cross: scan.cross_pages * PAGE,
        cross_files,
        failed: scan_list.len() - scan.scanned.len(),
        scanned: scan.scanned,
    })
}

#[cfg(test)]
mod tests {
    use crate::model::{Mode, Model, fmt};

    /// Smoke test against the live machine: collect, build the model, lay out both modes.
    #[test]
    fn live_snapshot() {
        let s = super::collect().expect("collect");
        let m = Model::build(&s);
        println!("total {} procs {} scanned {} failed {} cross {}", fmt(s.mem.total), s.procs.len(), s.scanned.len(), s.failed, fmt(s.cross));
        for c in &m.cats {
            println!("{:24} apps {:3} pv {:>10} sh_own {:>10}", c.key, c.apps.len(), fmt(c.pv), fmt(c.sh_own));
        }
        let pal = crate::treemap::Palette::new(true);
        for mode in [Mode::Private, Mode::Full] {
            let prims = crate::treemap::layout(&m, mode, true, 1400.0, 800.0, &pal);
            println!("prims {}", prims.len());
            assert!(prims.len() > 20);
        }
        assert!(s.mem.total > 0 && !s.procs.is_empty());
    }
}
