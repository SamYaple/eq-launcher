use anyhow::{Result, anyhow};
use clap::Parser;
use eq_install::{Control, Report, Selection, State, manifest, scan};
use serde_json::json;
use std::{collections::BTreeMap, fs, path::PathBuf, process::ExitCode, sync::atomic::AtomicBool};

/// Inspect a local installation without changing any files.
#[derive(Parser)]
enum Command {
    /// Exit 0 for verified or customized files, 1 for issues, 2 for a failed scan.
    Scan {
        /// Versioned JSON file describing the expected contents.
        #[arg(long)]
        manifest: PathBuf,
        /// Base installation profile.
        #[arg(long)]
        profile: String,
        /// Optional component. Repeat to add multiple components.
        #[arg(long)]
        extra: Vec<String>,
        /// Existing installation directory.
        #[arg(long)]
        target: PathBuf,
        /// Emit a JSON report. Unlisted file names are omitted in both formats.
        #[arg(long)]
        json: bool,
    },
}

// Only expose paths from the manifest. User files can contain character or
// account names even when expressed relative to the installation directory.
fn render(selected: &Selection, report: &Report, machine: bool) -> (String, bool) {
    let mut entries = selected
        .files
        .iter()
        .map(|e| (e.path.as_str(), e))
        .collect::<BTreeMap<_, _>>();
    let mut excluded = 0;
    let mut unexpected = 0;
    let mut unreadable = 0;
    let mut attention = false;
    let mut files = Vec::new();
    let mut lines = Vec::new();
    for f in &report.findings {
        let Some(entry) = entries.remove(f.path.as_str()) else {
            match f.state {
                State::Excluded => excluded += 1,
                State::Unexpected => unexpected += 1,
                _ => unreadable += 1,
            }
            continue;
        };
        attention |= !matches!(f.state, State::Verified | State::Customized);
        if machine {
            let mut file = json!({
                "component": entry.component,
                "kind": entry.kind,
                "path": entry.path,
                "state": f.state,
            });
            if let Some(actual) = &f.actual {
                file["actual"] = json!(actual);
                file["expected"] = json!({"size": entry.size, "sha256": entry.sha256});
            }
            files.push(file);
        } else {
            lines.push(format!(
                "{:?}\t{}\t{:?}\t{}",
                f.state, entry.component, entry.kind, entry.path
            ));
        }
    }
    attention |= unreadable > 0 || !entries.is_empty();
    let text = if machine {
        json!({
            "schema": 1,
            "revision": report.revision,
            "generation": selected.generation,
            "needs_attention": attention,
            "files": files,
            "coverage": {
                "excluded": excluded,
                "unexpected": unexpected,
                "unreadable_unlisted": unreadable,
                "unreported": entries.len()
            },
        })
        .to_string()
    } else {
        format!(
            "{} / revision {}\nState\tComponent\tKind\tFile\n{}\nOutside selection: {} excluded, {} unexpected, {} unreadable\nSelected files without results: {}\n{}",
            selected.generation,
            report.revision,
            lines.join("\n"),
            excluded,
            unexpected,
            unreadable,
            entries.len(),
            if attention {
                "Needs attention"
            } else {
                "Selected files verified or customized"
            }
        )
    };
    (text, attention)
}

fn run(command: Command) -> Result<(String, bool)> {
    let Command::Scan {
        manifest,
        profile,
        extra,
        target,
        json,
    } = command;
    let data = fs::read(manifest).map_err(|_| anyhow!("cannot read manifest"))?;
    let selected = manifest::resolve(&data, &profile, &extra)
        .map_err(|_| anyhow!("invalid manifest, profile or component selection"))?;
    let report = scan::inspect(
        &target,
        &selected,
        &Control {
            cancel: &AtomicBool::new(false),
            progress: &|_, _| {},
        },
    )
    .map_err(|_| anyhow!("scan failed, check directory access and links"))?;
    Ok(render(&selected, &report, json))
}

fn main() -> ExitCode {
    match run(Command::parse()) {
        Ok((text, attention)) => {
            println!("{text}");
            ExitCode::from(u8::from(attention))
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eq_install::{Entry, Finding, Kind};

    #[test]
    fn supports_repeated_extras_and_redacts_failed_reads() {
        let d = tempfile::tempdir().unwrap();
        let missing = d.path().join("private.json");
        let command = Command::try_parse_from([
            "eq-install-cli",
            "scan",
            "--target",
            ".",
            "--profile",
            "classic",
            "--extra",
            "first",
            "--extra",
            "second",
            "--json",
            "--manifest",
            missing.to_str().unwrap(),
        ])
        .unwrap();
        let Command::Scan {
            ref extra, json, ..
        } = command;
        assert_eq!(extra, &["first", "second"]);
        assert!(json);
        assert_eq!(
            run(command).unwrap_err().to_string(),
            "cannot read manifest"
        );
    }

    #[test]
    fn both_formats_cover_damage_without_exposing_private_paths() {
        let selection = Selection {
            revision: "r2".into(),
            generation: "fixture".into(),
            excluded: vec![],
            files: vec![Entry {
                path: "zone".into(),
                size: 3,
                sha256: "a".repeat(64),
                component: "classic".into(),
                kind: Kind::Required,
            }],
        };
        let mut report = Report {
            revision: selection.revision.clone(),
            findings: vec![
                Finding {
                    path: "zone".into(),
                    actual: Some(eq_install::Fingerprint {
                        size: 3,
                        sha256: "b".repeat(64),
                    }),
                    state: State::HashMismatch,
                },
                Finding {
                    path: "logs/private.log".into(),
                    actual: None,
                    state: State::Unexpected,
                },
                Finding {
                    path: "private.ini".into(),
                    actual: None,
                    state: State::Excluded,
                },
            ],
        };
        let (human, issue) = render(&selection, &report, false);
        assert!(issue && human.contains("HashMismatch") && !human.contains("private"));
        let (machine, issue) = render(&selection, &report, true);
        assert!(issue && !machine.contains("private"));
        let data: serde_json::Value = serde_json::from_str(&machine).unwrap();
        assert_eq!(data["schema"], 1);
        assert_eq!(data["revision"], "r2");
        assert_eq!(data["files"][0]["state"], "hash_mismatch");
        assert_eq!(data["files"][0]["component"], "classic");
        assert_eq!(
            data["files"][0]["actual"],
            json!({"size": 3, "sha256": "b".repeat(64)})
        );
        assert_eq!(
            data["files"][0]["expected"],
            json!({"size": 3, "sha256": "a".repeat(64)})
        );
        assert!(!human.contains(&"b".repeat(64)));
        assert_eq!(data["coverage"]["unexpected"], 1);
        assert_eq!(data["coverage"]["excluded"], 1);
        report.findings[0].state = State::Verified;
        report.findings[0].actual = None;
        let (verified, issue) = render(&selection, &report, true);
        assert!(!issue);
        let verified: serde_json::Value = serde_json::from_str(&verified).unwrap();
        assert!(verified["files"][0].get("actual").is_none());
        assert!(verified["files"][0].get("expected").is_none());
        report.findings[2].state = State::Unreadable;
        let (machine, issue) = render(&selection, &report, true);
        assert!(issue && !machine.contains("private"));
    }
}
