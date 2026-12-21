use super::*;
use serde_json::json;

const DEMO: &[u8] = include_bytes!("../../../fixtures/graphics-demo.json");

fn frame(catalog: &mut Catalog, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
    let input = egui::RawInput {
        events,
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800., 600.),
        )),
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| {
        catalog.controls(ui).unwrap();
    });
    output.textures_delta.clear();
    output
}

fn label(output: &egui::FullOutput, text: &str) -> egui::Pos2 {
    output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == text => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing label {text}"))
}

// Click the rendered checkbox text so the tests cover egui's second pass,
// including clicks on an option painted after the previously active option.
fn click(catalog: &mut Catalog, ctx: &egui::Context, text: &str) -> egui::FullOutput {
    let pos = label(&frame(catalog, ctx, vec![]), text);
    let mut events = vec![egui::Event::PointerMoved(pos)];
    for pressed in [true, false] {
        events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
    }
    frame(catalog, ctx, events)
}

#[test]
fn original_switches_graphics_and_can_return_to_stock_without_losing_maps() -> Result<()> {
    let mut doc: serde_json::Value = serde_json::from_slice(DEMO)?;
    doc["components"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"atlas","label":"Brewall's (demo)"}));
    doc["profiles"][1]["optional"]
        .as_array_mut()
        .unwrap()
        .push(json!("atlas"));
    doc["files"].as_array_mut().unwrap().push(json!({
        "path":"maps/demo.txt","component":"atlas","kind":"map",
        "size":5,"sha256":"a".repeat(64)
    }));
    let mut catalog = Catalog::load(serde_json::to_vec(&doc)?, "demo".into())?;
    catalog.switch_profile("legacy".into())?;
    let ctx = egui::Context::default();
    let out = frame(&mut catalog, &ctx, vec![]);
    assert!(!out.shapes.iter().any(|shape| matches!(&shape.shape,
        egui::Shape::Text(t) if matches!(t.galley.text(), TITANIUM_CLIENT | MA_CLIENT))));
    label(&out, "Choose one or none");
    click(&mut catalog, &ctx, "Brewall's (demo)");
    click(&mut catalog, &ctx, "EQ Classic HD (demo)");
    assert_eq!(
        catalog.extras,
        BTreeSet::from(["atlas".into(), "legacy-bright".into()])
    );
    let switched = click(&mut catalog, &ctx, "Highres 4X HD (demo)");
    assert!(switched.platform_output.num_completed_passes > 1);
    assert_eq!(
        catalog.extras,
        BTreeSet::from(["atlas".into(), "legacy-dark".into()])
    );
    assert!(catalog.conflict.is_none());
    click(&mut catalog, &ctx, "Highres 4X HD (demo)");
    assert_eq!(catalog.extras, BTreeSet::from(["atlas".into()]));
    assert!(
        catalog
            .selection()?
            .files
            .iter()
            .any(|f| f.component == "base")
    );
    Ok(())
}

#[test]
fn titanium_pack_download_selects_the_verified_cache_and_preserves_stock() -> Result<()> {
    let mut doc: serde_json::Value = serde_json::from_slice(DEMO)?;
    doc["profiles"][1]["label"] = "Titanium graphics".into();
    let select = |doc: &serde_json::Value| -> Result<Selection> {
        let mut catalog = Catalog::load(serde_json::to_vec(doc)?, torrents::NAME.into())?;
        catalog.switch_profile("legacy".into())?;
        let out = frame(&mut catalog, &egui::Context::default(), vec![]);
        label(&out, "Titanium graphics");
        assert!(!out.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Text(t) if t.galley.text() == TITANIUM_CLIENT)));
        catalog.extras.insert("legacy-bright".into());
        catalog.repair_selection()
    };
    let plan = select(&doc)?;
    assert_eq!(
        plan.files
            .iter()
            .filter(|f| f.component == "bright")
            .count(),
        2
    );
    assert!(
        plan.files
            .iter()
            .any(|f| f.path == "example.dds" && f.component == "base")
    );
    assert!(
        plan.files
            .iter()
            .all(|f| !plan.excluded.contains(&f.path) && f.component != "dark")
    );
    doc["files"][3]["sha256"] = "b".repeat(64).into();
    assert!(select(&doc).is_err());
    Ok(())
}

#[test]
fn native_accepts_multiple_packs_and_profile_switches_refresh_the_rule() -> Result<()> {
    let mut catalog = Catalog::load(DEMO.to_vec(), "demo".into())?;
    assert_eq!(catalog.profile, "native");
    assert!(!catalog.single_graphics);
    let ctx = egui::Context::default();
    let out = frame(&mut catalog, &ctx, vec![]);
    assert!(!out.shapes.iter().any(|shape| matches!(&shape.shape,
        egui::Shape::Text(t) if matches!(t.galley.text(), TITANIUM_CLIENT | MA_CLIENT))));
    assert!(!out.shapes.iter().any(|shape| matches!(&shape.shape,
        egui::Shape::Text(t) if t.galley.text()=="Select any")));
    click(&mut catalog, &ctx, "EQ Classic HD (demo)");
    click(&mut catalog, &ctx, "Highres 4X HD (demo)");
    assert_eq!(
        catalog.extras,
        BTreeSet::from(["bright".into(), "dark".into()])
    );
    assert!(catalog.conflict.is_none());
    catalog.switch_profile("legacy".into())?;
    assert!(catalog.single_graphics && catalog.extras.is_empty());
    catalog.switch_profile("native".into())?;
    assert!(!catalog.single_graphics && catalog.extras.is_empty());
    Ok(())
}

#[test]
fn rustle_skins_toggle_independently_on_both_clients() -> Result<()> {
    let mut catalog = Catalog::demo()?;
    for profile in ["classic", "classic-original"] {
        catalog.switch_profile(profile.into())?;
        let ctx = egui::Context::default();
        click(&mut catalog, &ctx, "Rustle");
        click(&mut catalog, &ctx, "Rustle 4K");
        assert_eq!(
            catalog.extras,
            BTreeSet::from(["skin-rustle".into(), "skin-rustle-4k".into()])
        );
        let plan = catalog.repair_selection()?;
        for path in [
            "uifiles/demo-rustle/demo.xml",
            "uifiles/demo-rustle-4k/demo.xml",
        ] {
            assert!(plan.files.iter().any(|entry| entry.path == path));
        }
        click(&mut catalog, &ctx, "Rustle");
        assert_eq!(catalog.extras, BTreeSet::from(["skin-rustle-4k".into()]));
        click(&mut catalog, &ctx, "Rustle 4K");
        assert!(catalog.extras.is_empty());
    }
    Ok(())
}

#[test]
fn install_packs_requires_a_selected_archive_and_target() -> Result<()> {
    let target = tempfile::tempdir()?;
    let mut app = Launcher::new()?;
    app.enable_torrents(Some(torrents::Bundle::test_only()))?;
    let mut doc: serde_json::Value = serde_json::from_slice(&app.catalog.bytes)?;
    let skin = doc["components"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|item| item["id"] == "skin-rustle")
        .unwrap();
    skin["publisher"] = json!({
        "page": "https://www.eqinterface.com/downloads/fileinfo.php?id=1234",
        "archives": [{
            "url": "https://www.eqinterface.com/example.zip", "size": 123,
            "sha256": "a".repeat(64), "strip_prefix": "demo",
            "destination": "uifiles/demo-rustle"
        }]
    });
    app.catalog = Catalog::load(serde_json::to_vec(&doc)?, torrents::NAME.into())?;
    // Inspect keyboard focus without clicking or starting a transfer.
    let accessible = |app: &mut Launcher| {
        let ctx = egui::Context::default();
        for step in 0..50 {
            let mut input = egui::RawInput::default();
            if step > 0 {
                for pressed in [true, false] {
                    input.events.push(egui::Event::Key {
                        key: egui::Key::Tab,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
            }
            let mut out = ctx.run_ui(input, |ui| app.settings(ui));
            out.textures_delta.clear();
            let pos = label(&out, "Install packs");
            if let Some(button) = ctx
                .memory(|memory| memory.focused())
                .and_then(|id| ctx.read_response(id))
                && button.rect.contains(pos)
                && button.enabled()
            {
                return true;
            }
        }
        false
    };
    app.catalog.extras.insert("skin-rustle".into());
    assert!(!accessible(&mut app));
    app.target = Some(target.path().to_owned());
    assert!(accessible(&mut app));
    app.catalog.extras.clear();
    app.catalog.extras.insert("skin-rustle-4k".into());
    assert!(!accessible(&mut app));
    assert!(app.job.is_none());
    Ok(())
}
