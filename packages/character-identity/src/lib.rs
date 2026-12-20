//! OCP character identity-only compiler — Sprint 0.5D.
//!
//! This package does NOT execute Soul instructions, own permissions, route
//! Skills, control movement, or change the installed Godot \`soul/1\` runtime.
//! Compiled creator data is untrusted characterization only.
#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::Path;
use std::sync::Arc;

pub const SCHEMA: &str = "ocp.identity/1";
const SOURCE_SCHEMA: &str = "soul/1";
const MAX_JSON_BYTES: usize = 64 * 1024;
const MAX_MARKDOWN_BYTES: usize = 64 * 1024;
const MAX_CACHE_ITEMS: usize = 32;
const TRAITS: [(&str, f32); 7] = [
    ("warmth", 0.65),
    ("humor", 0.45),
    ("formality", 0.45),
    ("initiative", 0.5),
    ("energy", 0.5),
    ("talkativeness", 0.45),
    ("movement", 0.5),
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CharacterIdentityContext {
    pub schema: String,
    pub name: String,
    pub descriptions: BTreeMap<String, String>,
    pub relationship_archetype: String,
    pub traits: BTreeMap<String, f32>,
    pub speaking: SpeakingStyle,
    /// Untrusted author-written characterization only. No security authority.
    pub characterization: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpeakingStyle {
    pub concise: bool,
    pub max_sentences: u8,
}

impl CharacterIdentityContext {
    pub fn fallback(name: &str) -> Result<Self, IdentityError> {
        let name = normalized_name(name)?;
        Ok(Self {
            schema: SCHEMA.to_owned(),
            name,
            descriptions: BTreeMap::new(),
            relationship_archetype: "companion".to_owned(),
            traits: default_traits(),
            speaking: SpeakingStyle {
                concise: true,
                max_sentences: 3,
            },
            characterization: String::new(),
        })
    }
}

/// Compile using \`soul.json\` structured identity if present; Markdown is a
/// creator-friendly fallback for new/standalone identity-only characters.
/// No inference, provider, filesystem or network access occurs here.
pub fn compile_identity(
    soul_json: Option<&str>,
    soul_md: Option<&str>,
) -> Result<CharacterIdentityContext, IdentityError> {
    if soul_json.is_none() && soul_md.is_none() {
        return Err(IdentityError::MissingSource);
    }
    if soul_json.is_some_and(|src| src.len() > MAX_JSON_BYTES) {
        return Err(IdentityError::UnsafeSource(
            "soul.json too large".to_owned(),
        ));
    }
    if soul_md.is_some_and(|src| src.len() > MAX_MARKDOWN_BYTES) {
        return Err(IdentityError::UnsafeSource("SOUL.md too large".to_owned()));
    }
    if let Some(json) = soul_json {
        return compile_json(json);
    }
    compile_markdown(soul_md.expect("checked above"))
}

fn compile_json(source: &str) -> Result<CharacterIdentityContext, IdentityError> {
    let root: Value =
        serde_json::from_str(source).map_err(|e| IdentityError::InvalidProfile(e.to_string()))?;
    let obj = object(&root, "soul profile")?;
    let schema = str_required(obj, "schema")?;
    if schema != SOURCE_SCHEMA {
        return Err(IdentityError::UnsupportedSchema(schema.to_owned()));
    }
    let identity = obj
        .get("identity")
        .ok_or_else(|| IdentityError::InvalidProfile("missing identity".to_owned()))?;
    let identity = object(identity, "identity")?;
    let mut output = CharacterIdentityContext::fallback(str_required(identity, "name")?)?;
    if let Some(descriptions) = obj_get_object(identity, "descriptions")? {
        for locale in ["th", "en"] {
            if let Some(value) = descriptions.get(locale) {
                let text = value.as_str().ok_or_else(|| {
                    IdentityError::InvalidProfile(format!("invalid {locale} description"))
                })?;
                let normalized = limit_chars(text.trim(), 1200);
                if !normalized.is_empty() {
                    output.descriptions.insert(locale.to_owned(), normalized);
                }
            }
        }
    }
    if let Some(value) = obj.get("relationshipArchetype") {
        let archetype = value
            .as_str()
            .ok_or_else(|| IdentityError::InvalidProfile("invalid archetype".to_owned()))?;
        if [
            "desktop-pet",
            "friend",
            "assistant",
            "companion",
            "mentor",
            "mascot",
        ]
        .contains(&archetype)
        {
            output.relationship_archetype = archetype.to_owned();
        }
    }
    if let Some(traits) = obj_get_object(obj, "traits")? {
        for (key, _) in TRAITS {
            if let Some(value) = traits.get(key) {
                let numeric = value
                    .as_f64()
                    .ok_or_else(|| IdentityError::InvalidProfile(format!("invalid trait {key}")))?;
                if !numeric.is_finite() {
                    return Err(IdentityError::InvalidProfile(format!(
                        "nonfinite trait {key}"
                    )));
                }
                output
                    .traits
                    .insert(key.to_owned(), numeric.clamp(0.0, 1.0) as f32);
            }
        }
    }
    if let Some(speaking) = obj_get_object(obj, "speakingStyle")? {
        if let Some(value) = speaking.get("concise") {
            output.speaking.concise = value
                .as_bool()
                .ok_or_else(|| IdentityError::InvalidProfile("invalid concise".to_owned()))?;
        }
        if let Some(value) = speaking.get("maxSentences") {
            let count = value
                .as_u64()
                .ok_or_else(|| IdentityError::InvalidProfile("invalid maxSentences".to_owned()))?;
            output.speaking.max_sentences = count.clamp(1, 6) as u8;
        }
    }
    if let Some(notes) = obj.get("customText") {
        let notes = notes
            .as_str()
            .ok_or_else(|| IdentityError::InvalidProfile("invalid customText".to_owned()))?;
        output.characterization = limit_chars(notes.trim(), 2400);
    }
    // Deliberately ignore behavior, tools, permissions, grants, Skills and
    // trigger fields in legacy Studio profiles. None belongs to identity.
    Ok(output)
}

fn compile_markdown(md: &str) -> Result<CharacterIdentityContext, IdentityError> {
    let mut name = None;
    let mut section = "";
    let mut lines = Vec::new();
    for line in md.lines() {
        let trimmed = line.trim();
        if let Some(heading) = trimmed.strip_prefix("# ") {
            if name.is_none() {
                let clean = heading.trim().trim_end_matches("— SOUL").trim();
                name = Some(normalized_name(clean)?);
            }
            section = "";
            continue;
        }
        if let Some(heading) = trimmed.strip_prefix("## ") {
            section = heading.trim();
            continue;
        }
        // Only explicitly creator-identity sections, plus introductory prose.
        // Old Studio "Runtime behavior" and any tool/permission sections are
        // intentionally excluded from the compiled narrative.
        let allowed = section.is_empty()
            || [
                "Identity",
                "Background",
                "Values",
                "Personality",
                "Personality traits",
                "Communication",
                "Speaking style",
                "ตัวตน",
                "ประวัติ",
                "บุคลิก",
                "ค่านิยม",
                "รูปแบบการพูด",
            ]
            .contains(&section);
        if !allowed || trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("Schema:")
            || trimmed.starts_with("Mode:")
            || trimmed.starts_with("Source:")
            || trimmed.starts_with("Relationship archetype:")
        {
            continue;
        }
        lines.push(trimmed);
    }
    let name =
        name.ok_or_else(|| IdentityError::InvalidProfile("SOUL.md needs a # name".to_owned()))?;
    let mut context = CharacterIdentityContext::fallback(&name)?;
    context.characterization = limit_chars(&lines.join("\n"), 2400);
    Ok(context)
}

fn normalized_name(value: &str) -> Result<String, IdentityError> {
    let name = limit_chars(value.trim(), 160);
    if name.is_empty() {
        return Err(IdentityError::InvalidProfile(
            "empty identity name".to_owned(),
        ));
    }
    Ok(name)
}

fn limit_chars(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

fn object<'a>(
    value: &'a Value,
    description: &str,
) -> Result<&'a Map<String, Value>, IdentityError> {
    value
        .as_object()
        .ok_or_else(|| IdentityError::InvalidProfile(format!("{description} must be an object")))
}

fn obj_get_object<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
) -> Result<Option<&'a Map<String, Value>>, IdentityError> {
    obj.get(key).map(|value| object(value, key)).transpose()
}

fn str_required<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<&'a str, IdentityError> {
    obj.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| IdentityError::InvalidProfile(format!("missing or invalid {key}")))
}

fn default_traits() -> BTreeMap<String, f32> {
    TRAITS
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

#[derive(Debug, Clone)]
struct CachedIdentity {
    source_json: Option<String>,
    source_md: Option<String>,
    compiled: Arc<CharacterIdentityContext>,
}

#[derive(Debug, Default)]
pub struct CharacterIdentityCache {
    by_character: BTreeMap<String, CachedIdentity>,
}
impl CharacterIdentityCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
    #[must_use]
    pub fn get(&self, key: &str) -> Option<Arc<CharacterIdentityContext>> {
        self.by_character
            .get(key)
            .map(|entry| Arc::clone(&entry.compiled))
    }
    #[must_use]
    pub fn len(&self) -> usize {
        self.by_character.len()
    }
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_character.is_empty()
    }
    pub fn invalidate(&mut self, key: &str) -> bool {
        self.by_character.remove(key).is_some()
    }
    pub fn update(
        &mut self,
        key: &str,
        source_json: Option<&str>,
        source_md: Option<&str>,
    ) -> Result<Arc<CharacterIdentityContext>, IdentityError> {
        if key.trim().is_empty() {
            return Err(IdentityError::InvalidProfile("empty cache key".to_owned()));
        }
        if let Some(entry) = self.by_character.get(key) {
            if entry.source_json.as_deref() == source_json
                && entry.source_md.as_deref() == source_md
            {
                return Ok(Arc::clone(&entry.compiled));
            }
        }
        let result = Arc::new(compile_identity(source_json, source_md)?);
        // Keep memory bounded in a long-running companion.
        if self.by_character.len() >= MAX_CACHE_ITEMS && !self.by_character.contains_key(key) {
            if let Some(oldest) = self.by_character.keys().next().cloned() {
                self.by_character.remove(&oldest);
            }
        }
        self.by_character.insert(
            key.to_owned(),
            CachedIdentity {
                source_json: source_json.map(ToOwned::to_owned),
                source_md: source_md.map(ToOwned::to_owned),
                compiled: Arc::clone(&result),
            },
        );
        Ok(result)
    }
}

/// Explicit package-asset helper. No arbitrary paths or symlink traversal
/// through the two expected asset files.
pub fn load_package_identity(root: &Path) -> Result<CharacterIdentityContext, IdentityError> {
    let assets = root.join("assets");
    for directory in [root, assets.as_path()] {
        let metadata = fs::symlink_metadata(directory)
            .map_err(|error| IdentityError::Io(error.to_string()))?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(IdentityError::UnsafeSource(directory.display().to_string()));
        }
    }
    let json = read_optional(&assets.join("soul.json"), MAX_JSON_BYTES)?;
    let markdown = read_optional(&assets.join("SOUL.md"), MAX_MARKDOWN_BYTES)?;
    compile_identity(json.as_deref(), markdown.as_deref())
}

fn read_optional(path: &Path, maximum: usize) -> Result<Option<String>, IdentityError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(value) => value,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(IdentityError::Io(error.to_string())),
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() || metadata.len() > maximum as u64 {
        return Err(IdentityError::UnsafeSource(path.display().to_string()));
    }
    let content = fs::read_to_string(path).map_err(|error| IdentityError::Io(error.to_string()))?;
    if content.len() > maximum {
        return Err(IdentityError::UnsafeSource(path.display().to_string()));
    }
    Ok(Some(content))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityError {
    MissingSource,
    UnsupportedSchema(String),
    InvalidProfile(String),
    UnsafeSource(String),
    Io(String),
}
impl fmt::Display for IdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingSource => write!(f, "missing Soul source"),
            Self::UnsupportedSchema(value) => write!(f, "unsupported Soul schema: {value}"),
            Self::InvalidProfile(value) => write!(f, "invalid Soul identity: {value}"),
            Self::UnsafeSource(value) => write!(f, "unsafe Soul source: {value}"),
            Self::Io(value) => write!(f, "Soul I/O: {value}"),
        }
    }
}
impl std::error::Error for IdentityError {}
