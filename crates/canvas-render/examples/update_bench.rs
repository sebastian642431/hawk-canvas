use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use canvas_core::deps::Deps;
use canvas_core::{deps, scan, store, Layout, LayoutFilter, Repo, ScanOptions, SymbolIndex};
use canvas_render::SceneData;

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

fn full_scan(root: &Path, cache: &Path) -> (f64, Repo) {
    let t = Instant::now();
    let opts = ScanOptions { cache: Some(cache.to_path_buf()), ..Default::default() };
    let mut repo = scan::scan(root, &opts, None);
    let (found, per_file) = deps::analyze_keeping(&mut repo);
    let _ = store::keep(&mut repo, &per_file, &opts);
    let layout = Layout::build_filtered(&repo, &LayoutFilter::default());
    let scene = SceneData::build(&repo, &layout);
    std::hint::black_box((found, scene));
    (ms(t), repo)
}

fn rebuild(repo: &Repo) -> (f64, f64) {
    let t = Instant::now();
    let layout = Layout::build_filtered(repo, &LayoutFilter::default());
    let layout_ms = ms(t);
    let t = Instant::now();
    std::hint::black_box(SceneData::build(repo, &layout));
    (layout_ms, ms(t))
}

fn same(repo: &Repo, layout: &Layout, filter: &LayoutFilter, found: &Deps, check: bool) -> &'static str {
    if !check {
        return "";
    }
    let whole = Layout::build_filtered(repo, filter);
    let wrong = layout.differences(&whole);
    assert!(wrong.is_empty(), "the layout differs: {:?}", &wrong[..wrong.len().min(5)]);
    assert!(repo.symbols.tidied() == SymbolIndex::build(&repo.files), "the symbol index differs");
    let (mut mine, mut built) = (found.clone(), deps::analyze(repo));
    (mine.ms, built.ms) = (0, 0);
    assert!(mine == built, "the dependencies differ");
    " (same as built again)"
}

fn main() {
    let root = PathBuf::from(std::env::args().nth(1).expect("usage: update_bench <folder> [--write] [--check]"));
    let write = std::env::args().any(|a| a == "--write");
    let check = std::env::args().any(|a| a == "--check");
    let cache = std::env::temp_dir().join(format!("update-bench-{}.bin", std::process::id()));
    let opts = ScanOptions::default();
    let (scan_ms, mut repo) = full_scan(&root, &cache);
    let (layout_ms, scene_ms) = rebuild(&repo);
    let t = Instant::now();
    let mut found = deps::analyze(&repo);
    let deps_ms = ms(t);
    let t = Instant::now();
    let index = SymbolIndex::build(&repo.files);
    let index_ms = ms(t);
    std::hint::black_box(index);
    println!(
        "{} files, {} lines, {} symbols, {} edges | scan {scan_ms:.0} ms | full rebuilds: layout {layout_ms:.1} ms, scene {scene_ms:.1} ms, symbol index {index_ms:.1} ms, dependencies {deps_ms:.1} ms",
        repo.files.len(),
        repo.total_lines,
        repo.symbols.count,
        found.edges.len()
    );

    let pick = (0..repo.files.len())
        .map(|i| (i + repo.files.len() / 2) % repo.files.len())
        .find(|&i| repo.files[i].rel_path.ends_with(".rs") || repo.files[i].rel_path.ends_with(".ts"))
        .expect("a source file");
    let rel = repo.files[pick].rel_path.clone();
    let text = repo.files[pick].text().to_string();
    println!("the file: {rel}");
    let filter = LayoutFilter::default();
    let mut layout = Layout::build_filtered(&repo, &filter);
    let one: BTreeSet<u32> = [pick as u32].into();

    let typed = format!("{text}\nfn typed_by_the_bench() {{}}\n");
    let t = Instant::now();
    repo.replace_source(pick, &typed, &opts);
    let replace_ms = ms(t);
    let t = Instant::now();
    let moved = layout.resize_file(&repo, &filter, pick).expect("in place");
    let laid_ms = ms(t);
    let t = Instant::now();
    repo.reindex_symbols();
    found.update_files(&repo, &one);
    let index_ms = ms(t);
    let placed: u32 = moved.iter().map(|r| r.end - r.start).sum();
    println!(
        "typing a line: text {replace_ms:.2} ms + layout {laid_ms:.3} ms ({placed} of {} boxes placed again), then symbols and imports {index_ms:.3} ms{}",
        layout.nodes.len(),
        same(&repo, &layout, &filter, &found, check)
    );

    let at = repo.files[pick].line_count() / 2;
    let line = format!("{}x", repo.files[pick].line(at));
    let t = Instant::now();
    repo.splice_lines(pick, at, 1, &[line.as_str()], &opts).expect("spliced in");
    let splice_ms = ms(t);
    let t = Instant::now();
    let moved = layout.resize_file(&repo, &filter, pick).expect("in place");
    let laid_ms = ms(t);
    let file = &repo.files[pick];
    let t = Instant::now();
    let done =
        scan::analysed(file.rel_path.clone(), file.text().to_string(), file.line_starts().to_vec(), file.serial());
    let worker_ms = ms(t);
    let t = Instant::now();
    repo.take_analysis(pick, done).expect("made for this text");
    repo.reindex_symbols();
    found.update_files(&repo, &one);
    let index_ms = ms(t);
    let placed: u32 = moved.iter().map(|r| r.end - r.start).sum();
    println!(
        "typing a character in place: lines {splice_ms:.3} ms + layout {laid_ms:.3} ms ({placed} boxes), off the keystroke: analysis on the worker {worker_ms:.2} ms, then symbols and imports {index_ms:.3} ms{}",
        same(&repo, &layout, &filter, &found, check)
    );

    let body: String = (0..20_000).map(|i| format!("    let v{i} = compute({i}) + other_value;\n")).collect();
    let big = format!("fn big() {{\n{body}}}\n");
    repo.replace_source(pick, &big, &opts);
    let typed = big.replacen("let v10000 ", "let v10000x ", 1);
    let t = Instant::now();
    repo.replace_source(pick, &typed, &opts);
    let whole_ms = ms(t);
    repo.replace_source(pick, &big, &opts);
    let t = Instant::now();
    repo.splice_lines(pick, 10_001, 1, &["    let v10000x = compute(10000) + other_value;"], &opts)
        .expect("spliced in");
    let splice_ms = ms(t);
    assert_eq!(repo.files[pick].text(), &typed[..typed.len() - 1]);
    println!("typing a character in a 20000-line file: the whole text again {whole_ms:.2} ms, the line spliced in {splice_ms:.3} ms");

    let t = Instant::now();
    repo.reload_file(pick, &opts);
    let reload_ms = ms(t);
    let t = Instant::now();
    found.update_files(&repo, &one);
    let deps_ms = ms(t);
    let t = Instant::now();
    let moved = layout.resize_file(&repo, &filter, pick).expect("in place");
    let laid_ms = ms(t);
    let placed: u32 = moved.iter().map(|r| r.end - r.start).sum();
    println!(
        "a file read again (save or another program): read and index {reload_ms:.2} ms + imports {deps_ms:.3} ms + layout {laid_ms:.3} ms ({placed} boxes){}",
        same(&repo, &layout, &filter, &found, check)
    );

    let folder =
        layout.nodes[layout.file_node[pick] as usize].parent.map(|p| layout.nodes[p as usize].rel_path.clone());
    let folded = LayoutFilter { collapsed: folder.iter().cloned().collect(), ..filter.clone() };
    let t = Instant::now();
    let from = layout.refilter(&repo, &folded, None).expect("its folders laid out again");
    let laid_ms = ms(t);
    let kept = from.iter().filter(|&&was| was != u32::MAX).count();
    println!(
        "collapse one folder ({}): layout {laid_ms:.3} ms ({kept} of {} boxes kept){}",
        folder.as_deref().unwrap_or(""),
        layout.nodes.len(),
        same(&repo, &layout, &folded, &found, check)
    );

    let t = Instant::now();
    repo.replace_source(pick, &typed, &opts);
    let replace_ms = ms(t);
    repo.reindex_symbols();
    found.update_files(&repo, &one);
    let t = Instant::now();
    layout.resize_file(&repo, &folded, pick).expect("only the folder's sum");
    let laid_ms = ms(t);
    println!(
        "a save inside it: text {replace_ms:.2} ms + layout {laid_ms:.3} ms{}",
        same(&repo, &layout, &folded, &found, check)
    );

    let t = Instant::now();
    layout.refilter(&repo, &filter, None).expect("its folders laid out again");
    let laid_ms = ms(t);
    println!("expand it again: layout {laid_ms:.3} ms{}", same(&repo, &layout, &filter, &found, check));

    let step = (repo.files.len() / 200).max(1);
    let shown: std::collections::HashSet<u32> =
        (0..repo.files.len() as u32).step_by(step).chain([pick as u32]).collect();
    let narrowed = LayoutFilter { only_files: Some(shown.clone()), ..filter.clone() };
    let t = Instant::now();
    layout = Layout::build_filtered(&repo, &narrowed);
    let built_ms = ms(t);
    let mut other = shown.clone();
    for f in (1..repo.files.len() as u32).step_by(step).take(5) {
        other.insert(f);
    }
    for f in shown.iter().copied().filter(|&f| f != pick as u32).take(5).collect::<Vec<_>>() {
        other.remove(&f);
    }
    let changed = LayoutFilter { only_files: Some(other), ..filter.clone() };
    let t = Instant::now();
    layout.refilter(&repo, &changed, None).expect("the folders of the files that came or went laid out again");
    let laid_ms = ms(t);
    println!(
        "filter change ({} files shown, 10 swapped): layout {laid_ms:.3} ms (laid out whole: {built_ms:.1} ms){}",
        shown.len(),
        same(&repo, &layout, &changed, &found, check)
    );

    let t = Instant::now();
    repo.reload_file(pick, &opts);
    let reload_ms = ms(t);
    found.update_files(&repo, &one);
    let t = Instant::now();
    layout.resize_file(&repo, &changed, pick).expect("in place with the filter on");
    let laid_ms = ms(t);
    println!(
        "save with filter active: read and index {reload_ms:.2} ms + layout {laid_ms:.3} ms{}",
        same(&repo, &layout, &changed, &found, check)
    );
    layout = Layout::build_filtered(&repo, &filter);
    let edge = found
        .edges
        .iter()
        .find(|e| found.in_cycle(e) && e.kind != deps::DepKind::Module)
        .or_else(|| found.edges.iter().find(|e| e.kind != deps::DepKind::Module))
        .copied()
        .expect("an import");
    let cyclic = found.in_cycle(&edge);
    let importer = edge.from as usize;
    let one_importer: BTreeSet<u32> = [edge.from].into();
    let kept = repo.files[importer].text().to_string();
    let cut: String = kept
        .split_inclusive('\n')
        .enumerate()
        .map(|(i, l)| if i == edge.line as usize { &l[l.trim_end_matches(['\r', '\n']).len()..] } else { l })
        .collect();
    for (step, text) in [("taken out", &cut), ("put back", &kept)] {
        repo.replace_source(importer, text, &opts);
        layout.resize_file(&repo, &filter, importer).expect("in place");
        repo.reindex_symbols();
        let t = Instant::now();
        found.update_files(&repo, &one_importer);
        let deps_ms = ms(t);
        println!(
            "one import {step} (in a cycle: {cyclic}, {} cycles): imports {deps_ms:.3} ms{}",
            found.cycles,
            same(&repo, &layout, &filter, &found, check)
        );
    }

    if !write {
        return;
    }
    let dir = Path::new(&rel).parent().map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default();
    let fresh = format!("{dir}/made_by_the_bench.ts");
    std::fs::write(repo.root.join(&fresh), "export function made(): number {\n    return 1;\n}\n").unwrap();
    let t = Instant::now();
    let at = repo.add_file(&fresh, &opts).expect("a new file");
    let add_ms = ms(t);
    let t = Instant::now();
    let resolved = found.insert_file(&repo, at as u32).expect("one by one");
    let deps_ms = ms(t);
    let t = Instant::now();
    layout.insert_file(&repo, &filter, at).expect("laid out around it");
    let laid_ms = ms(t);
    println!(
        "a file created: read and index {add_ms:.2} ms + imports of {resolved} files {deps_ms:.2} ms + layout {laid_ms:.2} ms{}",
        same(&repo, &layout, &filter, &found, check)
    );

    std::fs::remove_file(repo.root.join(&fresh)).unwrap();
    let at = repo.file_index(&fresh).unwrap();
    let t = Instant::now();
    let old = repo.remove_file(at);
    let remove_ms = ms(t);
    let t = Instant::now();
    let resolved = found.remove_file(&repo, at as u32, &old).expect("one by one");
    let deps_ms = ms(t);
    let t = Instant::now();
    layout.remove_file(&repo, &filter, at, &fresh).expect("laid out without it");
    let laid_ms = ms(t);
    println!(
        "a file deleted: taken out {remove_ms:.2} ms + imports of {resolved} files {deps_ms:.2} ms + layout {laid_ms:.2} ms{}",
        same(&repo, &layout, &filter, &found, check)
    );

    std::fs::write(repo.root.join(&fresh), "export function made(): number {\n    return 1;\n}\n").unwrap();
    let (created_ms, _) = full_scan(&root, &cache);
    println!("a file created (before: scanned again with what the last scan kept): {created_ms:.0} ms");
    std::fs::remove_file(repo.root.join(&fresh)).unwrap();
    let (deleted_ms, _) = full_scan(&root, &cache);
    println!("a file deleted (before: scanned again with what the last scan kept): {deleted_ms:.0} ms");
    let _ = std::fs::remove_file(&cache);
}
