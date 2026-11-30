//! Walks each process's working set (`QueryWorkingSet`) and attributes shared pages.
//!
//! * File-backed shared pages are identified by (mapped file, offset in mapping) and
//!   deduplicated across processes. A page seen only in processes of one app is that app's
//!   shared memory; a page seen in several apps is cross-app shared memory.
//! * Anonymous shared pages (pagefile-backed sections) can't be identified, so each process
//!   gets 1/ShareCount of each one (proportional set size).

use std::collections::{HashMap, HashSet};
use crate::winapi::ProcessHandle;

#[derive(Default)]
pub struct ScanResult {
    /// Pids whose working set could be read.
    pub scanned: HashSet<u32>,
    /// Pages shared only within one app (key: lower-case app name).
    pub app_file_pages: HashMap<String, u64>,
    pub app_anon_pss: HashMap<String, f64>,
    /// Pages shared by more than one app.
    pub cross_pages: u64,
    /// app -> mapped file path -> pages
    pub app_files: HashMap<String, HashMap<String, u64>>,
    pub cross_files: HashMap<String, u64>,
    pub cross_file_apps: HashMap<String, usize>,
}

struct Region {
    start: u64,
    end: u64,
    alloc_base: u64,
    file_id: u32,
}

/// `procs` is a list of (pid, app name). App names are matched case-insensitively.
pub fn scan(procs: &[(u32, String)]) -> ScanResult {
    let mut res = ScanResult::default();
    let mut file_ids: HashMap<String, u32> = HashMap::new();
    let mut files: Vec<String> = Vec::new();
    let mut owner: HashMap<u64, i32> = HashMap::new(); // page key -> app index, or -1 when several apps
    let mut app_idx: HashMap<String, i32> = HashMap::new();
    let mut app_names: Vec<String> = Vec::new();
    let mut cross_file_app_sets: HashMap<u32, HashSet<i32>> = HashMap::new();
    let mut buf: Vec<u64> = vec![0; 1 << 17];
    let mut name_buf = vec![0u16; 1024];

    for (pid, app) in procs {
        let app_l = app.to_lowercase();
        let ai = *app_idx.entry(app_l.clone()).or_insert_with(|| {
            app_names.push(app_l.clone());
            app_names.len() as i32 - 1
        });
        let Some(h) = ProcessHandle::open(*pid) else {
            continue;
        };

        // memory map: committed image / mapped regions with their file
        let mut regions: Vec<Region> = Vec::new();
        let mut name_cache: HashMap<u64, Option<u32>> = HashMap::new();
        let mut addr: u64 = 0;
        while let Some(m) = h.query_region(addr) {
            let (start, size) = (m.base, m.size);
            if size == 0 {
                break;
            }
            if m.file_backed {
                let ab = m.alloc_base;
                let fid = *name_cache.entry(ab).or_insert_with(|| {
                    let fname = h.mapped_file_name(ab, &mut name_buf)?;
                    Some(*file_ids.entry(fname.clone()).or_insert_with(|| {
                        files.push(fname);
                        files.len() as u32 - 1
                    }))
                });
                if let Some(file_id) = fid {
                    regions.push(Region { start, end: start + size, alloc_base: ab, file_id });
                }
            }
            addr = start + size;
            if addr >= 0x7FFF_FFFF_0000 {
                break;
            }
        }

        // working set
        let Some(entries) = h.query_working_set(&mut buf) else {
            continue;
        };
        res.scanned.insert(*pid);

        let mut anon_pss = 0.0f64;
        for &e in entries {
            let sc = ((e >> 5) & 7) as u32;
            let shared = (e >> 8) & 1 != 0;
            if !shared || sc <= 1 {
                continue;
            }
            let va = e & !0xFFF;
            let found = regions.binary_search_by(|r| {
                if va < r.start {
                    std::cmp::Ordering::Greater
                } else if va >= r.end {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Equal
                }
            });
            if let Ok(i) = found {
                let r = &regions[i];
                let key = ((r.file_id as u64) << 36) | ((va - r.alloc_base) >> 12);
                match owner.get(&key).copied() {
                    None => {
                        owner.insert(key, ai);
                    }
                    Some(o) if o == ai => {}
                    Some(-1) => {
                        cross_file_app_sets.entry(r.file_id).or_default().insert(ai);
                    }
                    Some(o) => {
                        owner.insert(key, -1);
                        let set = cross_file_app_sets.entry(r.file_id).or_default();
                        set.insert(ai);
                        set.insert(o);
                    }
                }
            } else {
                anon_pss += 1.0 / sc as f64;
            }
        }
        if anon_pss > 0.0 {
            *res.app_anon_pss.entry(app_l).or_default() += anon_pss;
        }
    }

    for (key, o) in owner {
        let fname = &files[(key >> 36) as usize];
        if o == -1 {
            res.cross_pages += 1;
            *res.cross_files.entry(fname.clone()).or_default() += 1;
        } else {
            let app = &app_names[o as usize];
            *res.app_file_pages.entry(app.clone()).or_default() += 1;
            *res.app_files.entry(app.clone()).or_default().entry(fname.clone()).or_default() += 1;
        }
    }
    for (fid, set) in cross_file_app_sets {
        res.cross_file_apps.insert(files[fid as usize].clone(), set.len());
    }
    res
}

