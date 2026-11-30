# memory-treemap

A native Rust/egui port of `memory-treemap.ps1`. It takes a snapshot of Windows memory usage and draws it as a
treemap: category → app → process, plus the non-process parts of RAM (kernel, modified, standby, free).

```
cargo run --release
```

Use a release build: the shared-page scan walks every page of every process's working set and is slow unoptimised.

## Using it

* **Refresh** (or `F5`) takes a new snapshot. It runs in a background thread, so the UI stays responsive.
* **Private working set / Full working set** switches how tiles are sized (see below).
* **Show available memory** shows or hides the standby cache and free tiles.
* Hover any tile for details: sizes, PID, hosted services, largest shared files, and so on.

Run it as administrator to cover more processes. Services and elevated processes can't be inspected otherwise, and
their shared pages end up in **Unattributed**.

## Reading the diagram

Each top-level frame is a category (browsers, dev tools, Windows & other, ...). Inside it, each app is a group of
its processes. Grey tiles are the parts of RAM that don't belong to a process: **Kernel** (non-paged pool, paged pool,
file cache, code and drivers), **Modified**, **Standby cache** and **Free**.

### Private working set (default)

Tiles add up exactly to physical RAM (or to in-use RAM with available memory hidden). Hatched tiles are shared
pages, counted once: inside an app if only that app's processes use them, in the grey **Shared across apps** tile if
several apps do. **Unattributed** is in-use RAM nothing above accounts for: shared memory of processes that couldn't
be inspected, page tables and other kernel overhead (in-use minus everything else).

### Full working set

Solid = private, hatched = shareable pages. Shared pages are counted in every process that maps them, so the chart
totals more than physical RAM.

### Why an app looks bigger than in Task Manager

Task Manager's "Memory" column is the **private working set**: RAM only that process uses. The **full working set**
also includes pages the process shares with others, mostly the same DLLs and code mapped into every process of an
app (think of every Chrome process). Summing working sets counts those pages once per process.

Inspecting each page and counting it once splits the shareable part in two: pages shared only between an app's own
processes (the hatched tile inside the app's group) and system DLLs that other apps map too (the grey **Shared across
apps** tile). An app's real footprint is its private working set plus its own shared pages.

### Memory Compression

Windows doesn't record which process each compressed page came from, so the tiles inside **Memory Compression** are an
estimate: the store split in proportion to each app's committed-but-not-resident memory (commit − private working
set). That also includes memory paged to disk or committed but never touched, so treat it as a ranking, not a
measurement.

## How it works

| Source | Used for |
| --- | --- |
| WMI `Win32_PerfRawData_PerfOS_Memory`, `Win32_OperatingSystem` | total/available/free RAM, pools, cache, kernel code, modified list |
| WMI `Win32_PerfRawData_PerfProc_Process` | per-process working set, private working set, commit |
| WMI `Win32_Process` | process names; Chromium/Electron role from `--type=` (only the role is kept, not the command line) |
| WMI `Win32_Service` | which services each `svchost` hosts |
| `src/wsscan.rs` (`QueryWorkingSet`, `VirtualQueryEx`, `GetMappedFileNameW`) | page-level shared-memory attribution |

The scan attributes shared pages as follows:

* File-backed shared pages are identified by (mapped file, offset in mapping) and deduplicated across processes.
  A page seen only in one app's processes is that app's shared memory; a page seen in several apps is cross-app.
* Anonymous shared pages (pagefile-backed sections) can't be identified, so each process gets 1/ShareCount of each
  one (proportional set size).

Layout is a squarified treemap (`src/treemap.rs`); apps are grouped into categories by process name in `src/model.rs`.

## Differences from the PowerShell version

* Output is a native window instead of `memory-treemap.html`; the summary stats, legend, explanation panel and
  table view were dropped (the explanation moved here).
* App names are matched case-insensitively everywhere.
* The "(N apps)" count next to cross-app files only counts apps involved in sharing that file. The C# scan
  also counted whichever app first touched each page, plus app index 0.
