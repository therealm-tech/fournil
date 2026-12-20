use wiremock::matchers::{header, header_exists, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

fn hosts(entries: &[&str]) -> ModelProvidersConfig {
    ModelProvidersConfig {
        openai_compatible_hosts: entries.iter().map(|&e| e.to_owned()).collect(),
        ..ModelProvidersConfig::default()
    }
}

async fn anthropic_answering(status: u16) -> (MockServer, HttpCheck) {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(status))
        .mount(&server)
        .await;
    let check = HttpCheck::new(&server.uri()).unwrap();
    (server, check)
}

#[tokio::test]
async fn lists_the_models_with_the_api_key_and_the_api_version() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header("x-api-key", "sk-ant-api03-key"))
        .and(header_exists("anthropic-version"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    let check = HttpCheck::new(&server.uri()).unwrap();

    let checked = check
        .check(Probe::AnthropicApiKey(Secret::new("sk-ant-api03-key")))
        .await;

    assert_eq!(checked, Ok(()));
}

#[tokio::test]
async fn lists_the_models_with_a_subscription_token_as_an_oauth_bearer() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header("authorization", "Bearer sk-ant-oat01-token"))
        .and(header("anthropic-beta", OAUTH_BETA))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    let check = HttpCheck::new(&server.uri()).unwrap();

    let checked = check
        .check(Probe::ClaudeSubscription(Secret::new("sk-ant-oat01-token")))
        .await;

    assert_eq!(checked, Ok(()));
}

#[tokio::test]
async fn reads_an_unauthorized_answer_as_a_refused_credential() {
    let (_server, check) = anthropic_answering(401).await;

    let checked = check
        .check(Probe::AnthropicApiKey(Secret::new("revoked")))
        .await;

    assert_eq!(checked, Err(CheckFailure::Refused));
}

#[tokio::test]
async fn follows_no_redirect() {
    let (_server, check) = anthropic_answering(307).await;

    let checked = check
        .check(Probe::AnthropicApiKey(Secret::new("sk-ant-api03-key")))
        .await;

    assert_eq!(checked, Err(CheckFailure::Status(307)));
}

#[tokio::test]
async fn lists_an_openai_compatible_endpoint_s_models_under_its_base_url() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header("authorization", "Bearer local-key"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    let check = HttpCheck::new("https://unused.example").unwrap();
    let base_url = Url::parse(&format!("{}/v1/", server.uri())).unwrap();

    let checked = check
        .check(Probe::OpenaiCompatible {
            base_url,
            key: Some(Secret::new("local-key")),
        })
        .await;

    assert_eq!(checked, Ok(()));
}

#[test]
fn hides_the_credential_of_a_probe() {
    let probe = Probe::ClaudeSubscription(Secret::new("sk-ant-oat01-token"));

    let printed = format!("{probe:?}");

    assert!(!printed.contains("sk-ant"), "{printed}");
}

#[test]
fn accepts_an_https_url_to_a_listed_host() {
    let url = base_url(
        "https://llm.internal.example:8443/v1",
        &hosts(&["llm.internal.example:8443"]),
    );

    assert_eq!(
        url.map(String::from).as_deref(),
        Ok("https://llm.internal.example:8443/v1")
    );
}

#[test]
fn refuses_a_host_the_operator_did_not_list() {
    for value in [
        "https://169.254.169.254/latest",
        "https://llm.internal.example:9000/v1",
        "https://localhost/v1",
    ] {
        let url = base_url(value, &hosts(&["llm.internal.example:8443"]));

        assert_eq!(url, Err(BaseUrlError::HostNotAllowed), "{value}");
    }
}

#[test]
fn refuses_plain_http_even_to_a_listed_host() {
    let url = base_url(
        "http://llm.internal.example/v1",
        &hosts(&["llm.internal.example"]),
    );

    assert_eq!(url, Err(BaseUrlError::NotHttps));
}

#[test]
fn refuses_a_url_carrying_a_user() {
    let url = base_url(
        "https://admin:pw@llm.internal.example/v1",
        &hosts(&["llm.internal.example"]),
    );

    assert_eq!(url, Err(BaseUrlError::Extra));
}

#[test]
fn offers_no_anthropic_model_when_pi_cannot_list_them() {
    let mut catalogue = MockModelCatalogue::new();
    catalogue
        .expect_anthropic_models()
        .returning(|| Err("cannot run `pi`".into()));

    let models = anthropic_models(&catalogue);

    assert_eq!(models, []);
}
