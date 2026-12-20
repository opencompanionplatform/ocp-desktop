//! Sprint 0.5E contract fixture from the real Rust presenter, not hand-authored JSON.
//! CLI: cargo run -p ocp-character-presenter --example semantic_bridge_fixture -- <output-json-path>
#![forbid(unsafe_code)]
use ocp_character_identity::compile_identity;
use ocp_character_presenter::{CharacterPresenter, Locale, PresentationRequest, SemanticNotice};
use serde_json::json;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("output file path required")?;
    let presenter = CharacterPresenter::new();
    let nene = compile_identity(
        Some(
            r#"{"schema":"soul/1","identity":{"name":"Nene"},"traits":{"warmth":0.95,"formality":0.2}}"#,
        ),
        None,
    )?;
    let zhang = compile_identity(
        Some(
            r#"{"schema":"soul/1","identity":{"name":"Zhang"},"traits":{"warmth":0.4,"formality":0.95}}"#,
        ),
        None,
    )?;
    let meeting = SemanticNotice::MeetingSoon {
        minutes: 10,
        title: Some("OCP Weekly".to_owned()),
    };
    let nene_request = PresentationRequest {
        character_id: "character.nene".to_owned(),
        locale: Locale::Thai,
        notice: meeting.clone(),
    };
    let zhang_request = PresentationRequest {
        character_id: "character.zhang".to_owned(),
        locale: Locale::English,
        notice: meeting,
    };
    let nene_bubble = presenter.render("character.nene", &nene, &nene_request)?;
    let zhang_bubble = presenter.render("character.zhang", &zhang, &zhang_request)?;
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&json!({
            "schema": "ocp.semantic-bridge-fixture/1",
            "nene": nene_bubble,
            "zhang": zhang_bubble
        }))?,
    )?;
    println!("RUST_FIXTURE_READY={path}");
    Ok(())
}
