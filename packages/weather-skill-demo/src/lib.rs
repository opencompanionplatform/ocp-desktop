//! Phase 6.8 brokered Weather Agent Skill demo.

#![forbid(unsafe_code)]

use ocp_skill_broker::{
    BrokerDecision, BrokerDeny, CapabilityBroker, ConsentChoice, ExecutionPermit,
};
use ocp_skill_capability::CapabilityManifest;
use ocp_skill_loader::SkillCatalog;
use ocp_skill_network_broker::{request_for_url, HttpTransport, NetworkBroker, NetworkBrokerError};
use serde::Deserialize;
use std::fmt;
use std::fs;
use std::path::Path;

pub const WEATHER_SKILL_ID: &str = "weather";
pub const OPEN_METEO_HOST: &str = "api.open-meteo.com";
pub const OPEN_METEO_BASE: &str = "https://api.open-meteo.com/v1/forecast";

#[derive(Debug, Clone, PartialEq)]
pub struct WeatherSnapshot {
    pub latitude: f64,
    pub longitude: f64,
    pub time: String,
    pub temperature_c: f64,
    pub weather_code: i32,
    pub wind_speed_kmh: f64,
}

#[derive(Debug, Deserialize)]
struct OpenMeteoResponse {
    latitude: f64,
    longitude: f64,
    current: OpenMeteoCurrent,
}

#[derive(Debug, Deserialize)]
struct OpenMeteoCurrent {
    time: String,
    temperature_2m: f64,
    weather_code: i32,
    wind_speed_10m: f64,
}

#[derive(Debug)]
pub struct WeatherDemo<T> {
    broker: CapabilityBroker,
    network: NetworkBroker<T>,
    manifest: CapabilityManifest,
}

impl<T> WeatherDemo<T>
where
    T: HttpTransport,
{
    pub fn prepare(skill_root: &Path, transport: T) -> Result<Self, WeatherError> {
        let report = SkillCatalog::discover([skill_root]);
        if !report.rejected.is_empty() || report.skills.len() != 1 {
            return Err(WeatherError::Skill(
                "weather skill discovery did not produce exactly one valid skill".into(),
            ));
        }
        let catalog = SkillCatalog::from_report(&report)
            .map_err(|error| WeatherError::Skill(error.to_string()))?;
        let activated = catalog
            .activate(WEATHER_SKILL_ID)
            .map_err(|error| WeatherError::Skill(error.to_string()))?;
        if activated.metadata.name != WEATHER_SKILL_ID {
            return Err(WeatherError::Skill("weather skill id mismatch".into()));
        }

        let manifest_json = fs::read_to_string(skill_root.join("ocp.skill.json"))
            .map_err(|error| WeatherError::Io(error.to_string()))?;
        let manifest = CapabilityManifest::parse(&manifest_json, WEATHER_SKILL_ID)
            .map_err(|error| WeatherError::Manifest(error.to_string()))?;

        let mut broker = CapabilityBroker::new();
        broker
            .register_manifest(manifest.clone())
            .map_err(|error| WeatherError::BrokerSetup(error.to_string()))?;

        Ok(Self {
            broker,
            network: NetworkBroker::new(transport),
            manifest,
        })
    }

    pub fn authorize_current(
        &mut self,
        latitude: f64,
        longitude: f64,
    ) -> Result<BrokerDecision, WeatherError> {
        let url = weather_url(latitude, longitude)?;
        let (_, request) = request_for_url(&url)?;
        Ok(self.broker.authorize(WEATHER_SKILL_ID, request))
    }

    pub fn resolve_consent(&mut self, prompt_id: u64, choice: ConsentChoice) -> BrokerDecision {
        self.broker.resolve_consent(prompt_id, choice)
    }

    pub fn fetch_current(
        &mut self,
        permit: ExecutionPermit,
        latitude: f64,
        longitude: f64,
    ) -> Result<WeatherSnapshot, WeatherError> {
        let url = weather_url(latitude, longitude)?;
        let authorized = self.broker.consume_permit(permit)?;
        let response = self.network.execute_get(
            authorized,
            &url,
            self.manifest.limits.max_output_bytes as usize,
        )?;
        let parsed: OpenMeteoResponse = serde_json::from_slice(&response.body)
            .map_err(|error| WeatherError::Json(error.to_string()))?;
        Ok(WeatherSnapshot {
            latitude: parsed.latitude,
            longitude: parsed.longitude,
            time: parsed.current.time,
            temperature_c: parsed.current.temperature_2m,
            weather_code: parsed.current.weather_code,
            wind_speed_kmh: parsed.current.wind_speed_10m,
        })
    }

    #[must_use]
    pub fn manifest(&self) -> &CapabilityManifest {
        &self.manifest
    }

    #[must_use]
    pub fn broker(&self) -> &CapabilityBroker {
        &self.broker
    }
}

pub fn weather_url(latitude: f64, longitude: f64) -> Result<String, WeatherError> {
    if !latitude.is_finite() || !(-90.0..=90.0).contains(&latitude) {
        return Err(WeatherError::InvalidLatitude(latitude));
    }
    if !longitude.is_finite() || !(-180.0..=180.0).contains(&longitude) {
        return Err(WeatherError::InvalidLongitude(longitude));
    }
    Ok(format!(
        "{OPEN_METEO_BASE}?latitude={latitude}&longitude={longitude}&current=temperature_2m,weather_code,wind_speed_10m&timezone=auto&forecast_days=1"
    ))
}

#[derive(Debug)]
pub enum WeatherError {
    Io(String),
    Skill(String),
    Manifest(String),
    BrokerSetup(String),
    Broker(BrokerDeny),
    Network(NetworkBrokerError),
    Json(String),
    InvalidLatitude(f64),
    InvalidLongitude(f64),
}

impl From<BrokerDeny> for WeatherError {
    fn from(value: BrokerDeny) -> Self {
        Self::Broker(value)
    }
}

impl From<NetworkBrokerError> for WeatherError {
    fn from(value: NetworkBrokerError) -> Self {
        Self::Network(value)
    }
}

impl fmt::Display for WeatherError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "weather I/O error: {error}"),
            Self::Skill(error) => write!(f, "weather skill error: {error}"),
            Self::Manifest(error) => write!(f, "weather manifest error: {error}"),
            Self::BrokerSetup(error) => write!(f, "weather broker setup error: {error}"),
            Self::Broker(error) => write!(f, "weather authorization error: {error}"),
            Self::Network(error) => write!(f, "weather network error: {error}"),
            Self::Json(error) => write!(f, "weather response JSON error: {error}"),
            Self::InvalidLatitude(value) => write!(f, "invalid latitude: {value}"),
            Self::InvalidLongitude(value) => write!(f, "invalid longitude: {value}"),
        }
    }
}

impl std::error::Error for WeatherError {}
