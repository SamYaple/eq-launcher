use super::*;
use eq_install::State;
use std::fs;

fn render(app: &mut Launcher) {
    let ctx = egui::Context::default();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800., 785.),
        )),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| app.draw(ui));
    out.textures_delta.clear();
    assert!(!out.shapes.is_empty());
}

fn finish(app: &mut Launcher) -> Outcome {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while app.job.is_some() {
        app.poll();
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(app.error.is_none(), "{:?}", app.error);
    render(app);
    app.output.take().unwrap()
}

#[test]
fn desktop_preview_preserves_customizations_and_rescans() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("EQ donor");
    let target = temp.path().join("EQ target");
    fs::create_dir_all(source.join("maps"))?;
    fs::create_dir_all(target.join("maps"))?;
    for path in [
        "core.dat",
        "classic.dat",
        "luclin.dat",
        "shared.dat",
        "maps/demo.txt",
    ] {
        fs::write(source.join(path), path)?;
    }
    fs::write(target.join("maps/demo.txt"), "personal map")?;
    fs::write(target.join("local.ini"), "preserve me")?;
    let mut app = Launcher::new()?;
    render(&mut app);
    app.catalog.extras.extend(["luclin".into(), "maps".into()]);
    app.target = Some(target.clone());
    app.donor = Some(source.clone());
    app.start(Request::Scan);
    let Outcome::Scanned(report, 0) = finish(&mut app) else {
        panic!("expected scan")
    };
    assert_eq!(
        report
            .findings
            .iter()
            .filter(|f| f.state == State::Missing)
            .count(),
        4
    );
    app.start(Request::Preview(source.clone()));
    let Outcome::Preview(plan) = finish(&mut app) else {
        panic!("expected preview")
    };
    assert_eq!(plan.additions().len(), 4);
    assert!(!target.join("core.dat").exists());
    app.start(Request::Apply(plan));
    let Outcome::Scanned(report, 4) = finish(&mut app) else {
        panic!("expected verified additions")
    };
    assert_eq!(
        report
            .findings
            .iter()
            .filter(|f| f.state == State::Verified)
            .count(),
        4
    );
    assert!(report.findings.iter().any(|f| f.state == State::Customized));
    assert_eq!(
        fs::read_to_string(target.join("maps/demo.txt"))?,
        "personal map"
    );
    assert_eq!(fs::read_to_string(target.join("local.ini"))?, "preserve me");
    app.start(Request::Preview(source));
    let Outcome::Preview(plan) = finish(&mut app) else {
        panic!("expected repeat preview")
    };
    assert!(plan.additions().is_empty());
    Ok(())
}

#[test]
fn invalid_component_cannot_start_installation() -> Result<()> {
    let mut app = Launcher::new()?;
    app.catalog.extras.insert("invalid".into());
    app.target = Some(tempfile::tempdir()?.path().to_owned());
    app.start(Request::Scan);
    assert!(app.job.is_none());
    assert!(app.error.is_some());
    render(&mut app);
    Ok(())
}
