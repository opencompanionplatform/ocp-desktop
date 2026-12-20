use ocp_skill_broker::{AuthorizationSource, BrokerDecision, ConsentChoice};
use ocp_skill_capability::{NetworkProtocol, RiskClass};
use ocp_skill_network_broker::{HttpResponse, HttpTransport, NetworkBrokerError, UreqTransport};
use ocp_weather_skill_demo::{weather_url, WeatherDemo, OPEN_METEO_HOST};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use url::Url;

fn demo_skill_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("examples")
        .join("skills")
        .join("weather")
}

#[derive(Debug, Clone)]
struct FakeTransport {
    calls: Arc<Mutex<Vec<String>>>,
    response: HttpResponse,
}

impl FakeTransport {
    fn weather() -> Self {
        Self {
            calls: Arc::new(Mutex::new(Vec::new())),
            response: HttpResponse {
                status: 200,
                body: br#"{
                  "latitude":13.75,
                  "longitude":100.5,
                  "current":{
                    "time":"2026-10-01T15:00",
                    "temperature_2m":31.2,
                    "weather_code":3,
                    "wind_speed_10m":8.4
                  }
                }"#
                .to_vec(),
                content_type: Some("application/json".into()),
            },
        }
    }
}

impl HttpTransport for FakeTransport {
    fn get(
        &self,
        url: &Url,
        _max_response_bytes: usize,
    ) -> Result<HttpResponse, NetworkBrokerError> {
        self.calls.lock().expect("calls lock").push(url.to_string());
        Ok(self.response.clone())
    }
}

#[test]
fn weather_skill_declares_only_exact_open_meteo_https_origin() {
    let fake = FakeTransport::weather();
    let demo = WeatherDemo::prepare(&demo_skill_root(), fake).expect("prepare weather");
    let manifest = demo.manifest();

    assert_eq!(manifest.capabilities.network.len(), 1);
    let grant = &manifest.capabilities.network[0];
    assert_eq!(grant.host, OPEN_METEO_HOST);
    assert_eq!(grant.port, 443);
    assert_eq!(grant.protocol, NetworkProtocol::Https);
    assert!(manifest.capabilities.filesystem.is_empty());
    assert!(manifest.capabilities.mcp.is_empty());
    assert!(manifest.capabilities.process.is_empty());
    assert!(manifest.capabilities.credentials.is_empty());
    assert!(!manifest.capabilities.clipboard.read);
    assert!(!manifest.capabilities.clipboard.write);
    assert!(!manifest.capabilities.computer.observe_screen);
    assert!(!manifest.capabilities.computer.control_input);
}

#[test]
fn first_weather_call_requires_consent_then_session_grant_is_reused() {
    let fake = FakeTransport::weather();
    let calls = fake.calls.clone();
    let mut demo = WeatherDemo::prepare(&demo_skill_root(), fake).expect("prepare weather");

    let prompt = match demo
        .authorize_current(13.7563, 100.5018)
        .expect("authorize")
    {
        BrokerDecision::ConsentRequired(prompt) => prompt,
        other => panic!("expected consent prompt, got {other:?}"),
    };
    assert_eq!(prompt.risk(), RiskClass::Medium);

    let permit = match demo.resolve_consent(prompt.id(), ConsentChoice::AllowSession) {
        BrokerDecision::Allowed(permit) => permit,
        other => panic!("expected permit, got {other:?}"),
    };
    assert_eq!(permit.source(), AuthorizationSource::SessionGrant);

    let snapshot = demo
        .fetch_current(permit, 13.7563, 100.5018)
        .expect("weather fetch");
    assert_eq!(snapshot.temperature_c, 31.2);
    assert_eq!(snapshot.weather_code, 3);
    assert_eq!(snapshot.wind_speed_kmh, 8.4);
    assert_eq!(calls.lock().expect("calls lock").len(), 1);

    let second = demo
        .authorize_current(13.7563, 100.5018)
        .expect("authorize again");
    let second_permit = match second {
        BrokerDecision::Allowed(permit) => permit,
        other => panic!("session grant should avoid another prompt, got {other:?}"),
    };
    assert_eq!(second_permit.source(), AuthorizationSource::SessionGrant);
    demo.fetch_current(second_permit, 13.7563, 100.5018)
        .expect("second weather fetch");
    assert_eq!(calls.lock().expect("calls lock").len(), 2);
}

#[test]
fn denying_network_consent_never_reaches_transport() {
    let fake = FakeTransport::weather();
    let calls = fake.calls.clone();
    let mut demo = WeatherDemo::prepare(&demo_skill_root(), fake).expect("prepare weather");

    let prompt = match demo
        .authorize_current(13.7563, 100.5018)
        .expect("authorize")
    {
        BrokerDecision::ConsentRequired(prompt) => prompt,
        other => panic!("expected consent prompt, got {other:?}"),
    };
    assert!(matches!(
        demo.resolve_consent(prompt.id(), ConsentChoice::Deny),
        BrokerDecision::Denied(_)
    ));
    assert!(calls.lock().expect("calls lock").is_empty());
}

#[test]
fn coordinates_are_validated_before_network_authorization() {
    assert!(weather_url(91.0, 0.0).is_err());
    assert!(weather_url(0.0, 181.0).is_err());
    assert!(weather_url(f64::NAN, 0.0).is_err());
}

#[test]
#[ignore = "live Open-Meteo network smoke"]
fn live_open_meteo_uses_brokered_https_only() {
    let transport = UreqTransport::new(Duration::from_secs(8));
    let mut demo =
        WeatherDemo::prepare(&demo_skill_root(), transport).expect("prepare live weather");
    let prompt = match demo
        .authorize_current(13.7563, 100.5018)
        .expect("authorize")
    {
        BrokerDecision::ConsentRequired(prompt) => prompt,
        other => panic!("expected consent prompt, got {other:?}"),
    };
    let permit = match demo.resolve_consent(prompt.id(), ConsentChoice::AllowOnce) {
        BrokerDecision::Allowed(permit) => permit,
        other => panic!("expected allow-once permit, got {other:?}"),
    };
    let snapshot = demo
        .fetch_current(permit, 13.7563, 100.5018)
        .expect("live Open-Meteo fetch");
    assert!(snapshot.temperature_c > -100.0 && snapshot.temperature_c < 100.0);
    assert!(!snapshot.time.is_empty());
    println!("live weather: {snapshot:?}");
}
