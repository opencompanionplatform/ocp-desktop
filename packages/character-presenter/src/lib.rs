//! OCP deterministic, model-free character bubble presenter — Sprint 0.5E.
//! Identity traits influence tone only. No permission, execution, model,
//! network, Skill invocation, or arbitrary author instructions are used.
#![forbid(unsafe_code)]

use ocp_character_identity::CharacterIdentityContext;
use ocp_proactive_engine::ProactiveSuggestion;
use ocp_shared_types::Envelope;
use serde::{Deserialize, Serialize};
use std::fmt;

pub const SCHEMA: &str = "ocp.presentation/1";
pub const PROACTIVE_SCHEMA: &str = "ocp.proactive-presentation/1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locale {
    Thai,
    English,
}
impl Locale {
    #[must_use]
    pub fn from_language(language: &str) -> Self {
        let normalized = language.to_ascii_lowercase();
        if normalized == "th" || normalized.starts_with("th-") || normalized.starts_with("th_") {
            Self::Thai
        } else {
            Self::English
        }
    }
    fn tag(self) -> &'static str {
        match self {
            Self::Thai => "th",
            Self::English => "en",
        }
    }
}

/// There is deliberately NO TaskCompleted variant: success requires a verified
/// Executor receipt, which is a separate later architecture gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SemanticNotice {
    MeetingSoon { minutes: u16, title: Option<String> },
    TaskSuggested { label: String },
    TaskRunning { label: String },
    TaskFailed { label: String },
    MeetingModeActive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresentationRequest {
    pub character_id: String,
    pub locale: Locale,
    pub notice: SemanticNotice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PresentationMood {
    Neutral,
    Attentive,
    Concerned,
}

/// Plain, bounded data-only presentation. Godot checks active character ID
/// again at dispatch, before its existing bubble.requested implementation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BubblePresentation {
    pub schema: String,
    pub character_id: String,
    pub locale: String,
    pub text: String,
    pub duration_ms: u32,
    pub mood: PresentationMood,
}

/// User-visible proactive offer. The suggestion/action identity is data only;
/// accepting it must enter the normal user-choice / Action Review path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProactiveBubblePresentation {
    pub schema: String,
    pub character_id: String,
    pub locale: String,
    pub suggestion_id: uuid::Uuid,
    pub skill_id: String,
    pub action_id: String,
    pub text: String,
    pub duration_ms: u32,
    pub mood: PresentationMood,
    pub requires_user_choice: bool,
}

#[derive(Debug, Default)]
pub struct CharacterPresenter;
impl CharacterPresenter {
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    pub fn render(
        &self,
        active_character_id: &str,
        identity: &CharacterIdentityContext,
        request: &PresentationRequest,
    ) -> Result<BubblePresentation, PresenterError> {
        if active_character_id.trim().is_empty() || request.character_id.trim().is_empty() {
            return Err(PresenterError::InvalidCharacter);
        }
        if request.character_id != active_character_id {
            return Err(PresenterError::StaleCharacter);
        }
        if identity.schema != ocp_character_identity::SCHEMA {
            return Err(PresenterError::InvalidIdentity);
        }
        let formal = identity.traits.get("formality").copied().unwrap_or(0.45) >= 0.75;
        let warm = identity.traits.get("warmth").copied().unwrap_or(0.65) >= 0.75;
        let locale = request.locale;

        let (text, duration_ms, mood) = match &request.notice {
            SemanticNotice::MeetingSoon { minutes, title } => {
                if !(1..=1440).contains(minutes) {
                    return Err(PresenterError::InvalidNotice(
                        "meeting interval outside 1..=1440".to_owned(),
                    ));
                }
                let title = title
                    .as_ref()
                    .map(|value| sanitized_display(value, 72))
                    .filter(|value| !value.is_empty());
                let text = match locale {
                    Locale::Thai => {
                        let suffix = title
                            .as_deref()
                            .map(|value| format!(" “{value}”"))
                            .unwrap_or_default();
                        if formal {
                            format!("การประชุม{suffix}จะเริ่มในอีก {minutes} นาที ต้องการให้เตรียมโน้ตหรือไม่")
                        } else if warm {
                            format!("อีก {minutes} นาทีมีประชุม{suffix}แล้วนะ ให้ช่วยเตรียมโน้ตไหม")
                        } else {
                            format!("อีก {minutes} นาทีจะเริ่มประชุม{suffix} ต้องการเตรียมโน้ตไหม")
                        }
                    }
                    Locale::English => {
                        let unit = if *minutes == 1 { "minute" } else { "minutes" };
                        let suffix = title
                            .as_deref()
                            .map(|value| format!(" “{value}”"))
                            .unwrap_or_default();
                        if formal {
                            format!("Your meeting{suffix} begins in {minutes} {unit}. Would you like to prepare notes?")
                        } else if warm {
                            format!("Heads up, your meeting{suffix} starts in {minutes} {unit}. Want me to help prepare notes?")
                        } else {
                            format!("Your meeting{suffix} starts in {minutes} {unit}. Want to prepare notes?")
                        }
                    }
                };
                (text, 4600, PresentationMood::Attentive)
            }
            SemanticNotice::TaskSuggested { label } => {
                let label = checked_label(label)?;
                let text = match locale {
                    Locale::Thai => {
                        if formal {
                            format!("ต้องการเริ่มงาน “{label}” หรือไม่")
                        } else {
                            format!("ให้ช่วยเริ่ม “{label}” ไหม")
                        }
                    }
                    Locale::English => {
                        if formal {
                            format!("Would you like to start “{label}”?")
                        } else {
                            format!("Want me to start “{label}”?")
                        }
                    }
                };
                (text, 3600, PresentationMood::Attentive)
            }
            SemanticNotice::TaskRunning { label } => {
                let label = checked_label(label)?;
                let text = match locale {
                    Locale::Thai => format!("กำลังดำเนินการ “{label}” อยู่"),
                    Locale::English => format!("Working on “{label}”."),
                };
                (text, 3200, PresentationMood::Neutral)
            }
            SemanticNotice::TaskFailed { label } => {
                let label = checked_label(label)?;
                let text = match locale {
                    Locale::Thai => format!("งาน “{label}” ไม่สำเร็จ ลองใหม่ได้เมื่อพร้อม"),
                    Locale::English => format!("Could not complete “{label}”. You can try again."),
                };
                (text, 4000, PresentationMood::Concerned)
            }
            SemanticNotice::MeetingModeActive => {
                let text = match locale {
                    Locale::Thai => "โหมดประชุมกำลังทำงานอยู่".to_owned(),
                    Locale::English => "Meeting mode is active.".to_owned(),
                };
                (text, 2700, PresentationMood::Neutral)
            }
        };
        Ok(BubblePresentation {
            schema: SCHEMA.to_owned(),
            character_id: request.character_id.clone(),
            locale: locale.tag().to_owned(),
            text,
            duration_ms,
            mood,
        })
    }

    pub fn render_proactive_offer(
        &self,
        active_character_id: &str,
        identity: &CharacterIdentityContext,
        character_id: &str,
        locale: Locale,
        suggestion: &ProactiveSuggestion,
        label: &str,
    ) -> Result<ProactiveBubblePresentation, PresenterError> {
        if suggestion.skill_id.trim().is_empty() || suggestion.action_id.trim().is_empty() {
            return Err(PresenterError::InvalidNotice(
                "proactive suggestion is missing Skill/action identity".to_owned(),
            ));
        }
        let bubble = self.render(
            active_character_id,
            identity,
            &PresentationRequest {
                character_id: character_id.to_owned(),
                locale,
                notice: SemanticNotice::TaskSuggested {
                    label: label.to_owned(),
                },
            },
        )?;
        Ok(ProactiveBubblePresentation {
            schema: PROACTIVE_SCHEMA.to_owned(),
            character_id: bubble.character_id,
            locale: bubble.locale,
            suggestion_id: suggestion.suggestion_id,
            skill_id: suggestion.skill_id.clone(),
            action_id: suggestion.action_id.clone(),
            text: bubble.text,
            duration_ms: bubble.duration_ms,
            mood: bubble.mood,
            requires_user_choice: true,
        })
    }
}

fn checked_label(value: &str) -> Result<String, PresenterError> {
    let normalized = sanitized_display(value, 72);
    if normalized.is_empty() {
        return Err(PresenterError::InvalidNotice("empty task label".to_owned()));
    }
    Ok(normalized)
}

fn sanitized_display(raw: &str, max_chars: usize) -> String {
    // Plain label text, never markup. Keep localized Unicode.
    let no_controls: String = raw
        .chars()
        .filter(|ch| !ch.is_control() || ch.is_whitespace())
        .map(|ch| if "<>{}".contains(ch) { ' ' } else { ch })
        .collect();
    no_controls
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Mapping for an already-registered event. Active meeting mode is *not* a
/// future Calendar reminder. Unknown activity state stays silent.
#[must_use]
pub fn semantic_from_activity_event(event: &Envelope) -> Option<SemanticNotice> {
    if event.validate().is_err() || event.event_type != "ocp.activity.state-changed" {
        return None;
    }
    if event.data.get("to").and_then(|value| value.as_str()) == Some("Meeting") {
        Some(SemanticNotice::MeetingModeActive)
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresenterError {
    InvalidCharacter,
    StaleCharacter,
    InvalidIdentity,
    InvalidNotice(String),
}
impl fmt::Display for PresenterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidCharacter => write!(f, "missing character identity"),
            Self::StaleCharacter => write!(f, "stale character: presentation suppressed"),
            Self::InvalidIdentity => write!(f, "invalid compiled character identity"),
            Self::InvalidNotice(message) => write!(f, "invalid semantic notice: {message}"),
        }
    }
}
impl std::error::Error for PresenterError {}
