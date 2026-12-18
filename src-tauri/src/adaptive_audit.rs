//! Opt-in live test. Known registrations supply only the denominator and matching
//! executable paths. No product capability map, launcher overrides or stored votes.
use super::*;
use crate::agent_capabilities::{new_entry, profiles};
use crate::procs::profile_windows::same_path;

#[test]
#[ignore = "read-only live census with no product rules"]
fn real_blind_capabilities() {
    let reference = installed_products(&read_store().unwrap());
    let (traces, warning) =
        software_probe::collect(&crate::discover::ai_install_roots(), &Default::default()).unwrap();
    assert!(warning.is_empty(), "incomplete software scan");
    let mut store = DiscoveryStore {
        traces,
        ..Default::default()
    };
    let mut metadata = store.traces.clone();
    for t in &mut metadata {
        t.launch.clear();
    }
    let mut cards = classifier::classify(&metadata, &[], &RuleSet::default(), &BTreeMap::new());
    restore_launchers(&store, &[], &[], &mut cards);
    let mut all = BTreeMap::new();
    for c in cards
        .iter()
        .filter(|c| c.executable && c.status == "recognized")
    {
        let path = crate::discover::norm_path(&c.path);
        *all.entry(path).or_insert(0usize) += 1;
        if !reference
            .values()
            .any(|r| r.is_agent() && same_path(Path::new(&r.path), Path::new(&c.path)))
        {
            println!("blind outside reference name={:?}", c.name);
        }
    }
    println!(
        "blind all={} repeated_paths={}",
        all.values().sum::<usize>(),
        all.values().filter(|&&n| n > 1).count()
    );
    let snap = crate::procs::snapshot_fresh();
    let mut counts = [0usize; 12];
    let mut totals = [0usize; 6];
    let mut seen = HashSet::new();
    for target in reference.values().filter(|p| p.is_agent()) {
        let exe = Path::new(&target.path);
        assert!(
            seen.insert(crate::discover::norm_path(&target.path)),
            "duplicate reference executable"
        );
        let best = cards
            .iter()
            .filter(|c| {
                c.executable && c.status != "excluded" && same_path(Path::new(&c.path), exe)
            })
            .max_by_key(|c| (c.inferred, c.entry_key.is_empty(), c.suggested));
        if best.is_none() {
            println!(
                "unmatched {} file={:?} safe={}",
                target.id,
                exe.file_name(),
                exe.is_file()
            );
        }
        let hit = best.is_some_and(|c| c.inferred);
        let suggested = best.is_some_and(|c| c.suggested);
        let label = exe.file_stem().unwrap().to_string_lossy().into_owned();
        let app = if let Some(c) = best {
            candidate_app(c, &[])
        } else {
            new_entry(
                format!("auto-inventory-unseen-{}", seen.len()),
                label,
                target.path.clone(),
            )
        };
        assert!(app.id.starts_with("auto-inventory-") && app.profile.is_none() && !app.isolatable);
        if let Some(c) = best.filter(|c| !c.launch.is_empty()) {
            store.launchers.insert(app.id.clone(), c.launch.clone());
        }
        let direct = direct_from_store(&store, &app, exe);
        let unique = !store.traces.iter().filter(|t| t.executable).any(|t| {
            let p = Path::new(&t.path);
            !same_path(p, exe)
                && p.file_stem()
                    .zip(exe.file_stem())
                    .is_some_and(|(a, b)| crate::agent_capabilities::same_source_name(a, b))
        });
        if !unique {
            let aliases: std::collections::BTreeSet<_> = store
                .traces
                .iter()
                .filter(|t| t.executable)
                .filter_map(|t| Path::new(&t.path).file_stem())
                .filter(|stem| {
                    crate::agent_capabilities::same_source_name(stem, exe.file_stem().unwrap())
                })
                .collect();
            println!("ambiguous {} {:?}", target.id, aliases);
        }
        // Run the generic engine even for programs that would need manual admission.
        let a = profiles::blind_overview(
            &app,
            exe,
            direct,
            &snap,
            unique,
            &reg::other_profile_claims(&target.id),
        )
        .unwrap_or(Value::Null);
        let src = &a["sources"];
        if src["deferred"] == true {
            println!("deferred {}", target.id);
        }
        let profile = src["profile"] == true;
        let record = src["records"].as_array().is_some_and(|v| !v.is_empty());
        let plans = src["plan_schema"] == true;
        for (n, b) in totals.iter_mut().zip([
            profile,
            record,
            plans,
            hit && record,
            profile || record,
            src["files"].as_u64().unwrap_or(0) > 0,
        ]) {
            *n += usize::from(b);
        }
        println!(
            "source {} unique={} profile={} records={} plans={}",
            target.id, unique, profile, src["records"], plans
        );
        let windows = a["windows"].as_array().map_or(0, Vec::len);
        let multi = a["multi"] == true;
        let accounts = a["accounts"] == true;
        let fresh = a["quota"] == true;
        let offered = a["family"].is_string();
        assert!(!accounts || multi);
        for (n, b) in counts.iter_mut().zip([
            true,
            hit,
            offered,
            windows > 0,
            multi,
            accounts,
            fresh,
            hit && offered,
            hit && windows > 0,
            hit && multi,
            hit && accounts,
            hit && fresh,
        ]) {
            *n += usize::from(b);
        }
        println!(
            "blind {} scan={} direct={} family={} windows={} multi={} accounts={} fresh={}",
            target.id,
            if hit {
                "auto"
            } else if suggested {
                "suggest"
            } else if best.is_some() {
                "manual"
            } else {
                "absent"
            },
            direct,
            a["family"],
            windows,
            multi,
            accounts,
            fresh
        );
    }
    println!(
        "source totals profile/record/plan_schema/auto_record/either/snapshot_files={totals:?}"
    );
    assert!(counts[0] > 0);
    println!(
        "blind totals n/auto/trial/windows/multi/accounts/fresh/auto_trial/auto_windows/auto_multi/auto_accounts/auto_fresh={counts:?} traces={}",
        store.traces.len()
    );
}
