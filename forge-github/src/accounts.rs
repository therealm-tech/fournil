//! Who reads the UI: the user authorization flow of fournil's own App, and read access asked
//! with the App's installation tokens.

use domain::ports::forge::{Accounts, AuthorizationGrant, AuthorizationRequest, ForgeAccount};
use domain::ports::{PortError, PortResult};
use domain::repo::{ForgeId, RepoRef};
use domain::secret::Secret;
use domain::ticket::Access;
use tracing::debug;

use crate::api::{encode, other};
use crate::model::{Permission, Person, Repository};
use crate::{GithubError, GithubForge, Location, access_of};

impl GithubForge {
    fn own(&self, forge: &ForgeId) -> PortResult<()> {
        if *forge == self.forge {
            Ok(())
        } else {
            Err(other(GithubError::NotGithub(forge.clone())))
        }
    }

    /// Whether the account reads the repository: anyone does a public one, a collaborator
    /// with at least `read` a private or internal one. `login` keeps the account's current
    /// login, looked up by id once per call: a login renamed since the person logged in may
    /// belong to someone else by now.
    async fn reads(
        &self,
        at: &Location,
        account: &ForgeAccount,
        login: &mut Option<String>,
    ) -> PortResult<bool> {
        let repository: Repository = self.api.get(&at.owner, &at.base).await?;
        if repository.private == Some(false) {
            return Ok(true);
        }
        let current = if let Some(current) = login {
            current.clone()
        } else {
            let person: Person = self
                .api
                .get(&at.owner, &format!("/user/{}", account.id))
                .await?;
            login.insert(person.login).clone()
        };
        let path = format!("{}/collaborators/{}/permission", at.base, encode(&current));
        let permission: Option<Permission> = self.api.get_optional(&at.owner, &path).await?;
        Ok(permission.is_some_and(|p| access_of(&p) >= Access::Read))
    }
}

impl Accounts for GithubForge {
    /// GitHub Apps take no scope: a user token of the App reads who the person is, and only
    /// what both the person and the App may.
    fn authorization_url(
        &self,
        forge: &ForgeId,
        request: &AuthorizationRequest,
    ) -> PortResult<String> {
        self.own(forge)?;
        let url = reqwest::Url::parse_with_params(
            &format!("{}/login/oauth/authorize", self.web_url),
            [
                ("client_id", request.client_id.as_str()),
                ("redirect_uri", &request.redirect_uri),
                ("state", &request.state),
                ("code_challenge", &request.code_challenge),
                ("code_challenge_method", "S256"),
                ("allow_signup", "false"),
            ],
        )
        .map_err(|e| other(GithubError::OAuth(e.to_string())))?;
        Ok(url.into())
    }

    async fn redeem(&self, forge: &ForgeId, grant: &AuthorizationGrant) -> PortResult<Secret> {
        self.own(forge)?;
        let url = format!("{}/login/oauth/access_token", self.web_url);
        let token = self
            .api
            .redeem(
                &url,
                &[
                    ("client_id", &grant.client_id),
                    ("client_secret", grant.client_secret.expose()),
                    ("code", grant.code.expose()),
                    ("redirect_uri", &grant.redirect_uri),
                    ("code_verifier", grant.code_verifier.expose()),
                ],
            )
            .await?;
        debug!(forge = %self.forge, "redeemed an authorization code");
        Ok(token)
    }

    async fn identify(&self, forge: &ForgeId, token: &Secret) -> PortResult<ForgeAccount> {
        self.own(forge)?;
        let person: Person = self.api.get_as("/user", token).await?;
        debug!(forge = %self.forge, login = %person.login, "read whose token it is");
        Ok(ForgeAccount {
            forge: self.forge.clone(),
            id: person.id,
            login: person.login,
        })
    }

    async fn readable(
        &self,
        account: &ForgeAccount,
        repositories: &[RepoRef],
    ) -> PortResult<Vec<RepoRef>> {
        if account.forge != self.forge {
            return Err(other(GithubError::ForeignAccount(
                self.forge.clone(),
                account.clone(),
            )));
        }
        let mut login = None;
        let mut readable = Vec::new();
        for repo in repositories {
            let at = self.locate(repo)?;
            match self.reads(&at, account, &mut login).await {
                Ok(true) => readable.push(repo.clone()),
                Ok(false) => {}
                Err(error @ (PortError::NotFound(_) | PortError::Denied(_))) => {
                    debug!(%repo, %error, "the app cannot tell who reads the repository");
                }
                Err(error) => return Err(error),
            }
        }
        debug!(
            forge = %self.forge,
            login = %account.login,
            readable = readable.len(),
            of = repositories.len(),
            "read an account's access"
        );
        Ok(readable)
    }

    async fn readable_with(
        &self,
        forge: &ForgeId,
        token: &Secret,
        repositories: &[RepoRef],
    ) -> PortResult<Vec<RepoRef>> {
        self.own(forge)?;
        let mut readable = Vec::new();
        for repo in repositories {
            let at = self.locate(repo)?;
            match self.api.get_as::<Repository>(&at.base, token).await {
                Ok(_) => readable.push(repo.clone()),
                Err(PortError::NotFound(_) | PortError::Denied(_)) => {}
                Err(error) => return Err(error),
            }
        }
        debug!(
            forge = %self.forge,
            readable = readable.len(),
            of = repositories.len(),
            "read what a token may read"
        );
        Ok(readable)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wiremock::matchers::{body_string_contains, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::GithubSettings;
    use crate::auth::tests::test_private_key;
    use crate::testing::{BASE, directory, forge, repo, respond};

    fn github() -> ForgeId {
        ForgeId("github".into())
    }

    fn ada() -> ForgeAccount {
        ForgeAccount {
            forge: github(),
            id: 42,
            login: "ada".into(),
        }
    }

    /// A forge whose web pages, and so its OAuth endpoints, are the fake API's too.
    async fn forge_with_web() -> (MockServer, GithubForge) {
        let server = MockServer::start().await;
        let forge = GithubForge::new(
            github(),
            &GithubSettings {
                web_url: server.uri(),
                api_url: server.uri(),
                app_id: 1,
                private_key: test_private_key(),
            },
            directory(),
        )
        .unwrap();
        (server, forge)
    }

    fn grant() -> AuthorizationGrant {
        AuthorizationGrant {
            client_id: "Iv1.abc".into(),
            client_secret: Secret::new("client-secret"),
            code: Secret::new("the-code"),
            redirect_uri: "https://ui.example/auth/github/callback".into(),
            code_verifier: Secret::new("the-verifier"),
        }
    }

    async fn private_shop(server: &MockServer) {
        respond(
            server,
            "GET",
            BASE,
            200,
            json!({ "full_name": "acme/shop", "default_branch": "main", "private": true }),
        )
        .await;
        respond(
            server,
            "GET",
            "/user/42",
            200,
            json!({ "id": 42, "login": "ada" }),
        )
        .await;
    }

    async fn permission(server: &MockServer, login: &str, permission: &str) {
        respond(
            server,
            "GET",
            &format!("{BASE}/collaborators/{login}/permission"),
            200,
            json!({ "permission": permission, "role_name": permission }),
        )
        .await;
    }

    #[tokio::test]
    async fn sends_the_browser_to_the_app_authorization_page_with_a_pkce_challenge() {
        let (_server, forge) = forge().await;
        let request = AuthorizationRequest {
            client_id: "Iv1.abc".into(),
            redirect_uri: "https://ui.example/auth/github/callback".into(),
            state: "st".into(),
            code_challenge: "ch".into(),
        };

        let url = forge.authorization_url(&github(), &request).unwrap();

        assert_eq!(
            url,
            "https://github.com/login/oauth/authorize?client_id=Iv1.abc&redirect_uri=https%3A%2F%2Fui.example%2Fauth%2Fgithub%2Fcallback&state=st&code_challenge=ch&code_challenge_method=S256&allow_signup=false"
        );
    }

    #[tokio::test]
    async fn redeems_a_code_with_its_pkce_verifier() {
        let (server, forge) = forge_with_web().await;
        Mock::given(method("POST"))
            .and(path("/login/oauth/access_token"))
            .and(header("accept", "application/json"))
            .and(body_string_contains("code=the-code"))
            .and(body_string_contains("code_verifier=the-verifier"))
            .and(body_string_contains("client_secret=client-secret"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({ "access_token": "ghu_person", "token_type": "bearer", "scope": "" }),
            ))
            .mount(&server)
            .await;

        let token = forge.redeem(&github(), &grant()).await.unwrap();

        assert_eq!(token.expose(), "ghu_person");
    }

    #[tokio::test]
    async fn reports_a_code_github_refuses_as_denied() {
        let (server, forge) = forge_with_web().await;
        respond(
            &server,
            "POST",
            "/login/oauth/access_token",
            200,
            json!({ "error": "bad_verification_code", "error_description": "The code passed is incorrect or expired." }),
        )
        .await;

        let result = forge.redeem(&github(), &grant()).await;

        assert!(
            matches!(&result, Err(PortError::Denied(m)) if m.contains("bad_verification_code")),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn reads_the_account_a_token_belongs_to_with_that_token() {
        let (server, forge) = forge().await;
        Mock::given(method("GET"))
            .and(path("/user"))
            .and(header("authorization", "Bearer ghu_person"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "id": 42, "login": "ada" })),
            )
            .mount(&server)
            .await;

        let account = forge
            .identify(&github(), &Secret::new("ghu_person"))
            .await
            .unwrap();

        assert_eq!(account, ada());
    }

    #[tokio::test]
    async fn refuses_a_token_github_does_not_know() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            "/user",
            401,
            json!({ "message": "Bad credentials" }),
        )
        .await;

        let result = forge.identify(&github(), &Secret::new("ghu_revoked")).await;

        assert!(matches!(result, Err(PortError::Denied(_))));
    }

    #[tokio::test]
    async fn reads_a_repository_the_token_itself_reads() {
        let (server, forge) = forge().await;
        Mock::given(method("GET"))
            .and(path(BASE))
            .and(header("authorization", "Bearer github_pat_reader"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({ "full_name": "acme/shop", "default_branch": "main", "private": true }),
            ))
            .mount(&server)
            .await;

        let readable = forge
            .readable_with(&github(), &Secret::new("github_pat_reader"), &[repo()])
            .await
            .unwrap();

        assert_eq!(readable, [repo()]);
    }

    #[tokio::test]
    async fn reads_nothing_with_a_token_the_repository_is_hidden_from() {
        let (server, forge) = forge().await;
        Mock::given(method("GET"))
            .and(path(BASE))
            .and(header("authorization", "Bearer ghu_other_app"))
            .respond_with(
                ResponseTemplate::new(404).set_body_json(json!({ "message": "Not Found" })),
            )
            .mount(&server)
            .await;

        let readable = forge
            .readable_with(&github(), &Secret::new("ghu_other_app"), &[repo()])
            .await
            .unwrap();

        assert_eq!(readable, Vec::<RepoRef>::new());
    }

    #[tokio::test]
    async fn lets_any_account_read_a_public_repository() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            BASE,
            200,
            json!({ "full_name": "acme/shop", "default_branch": "main", "private": false }),
        )
        .await;

        let readable = forge.readable(&ada(), &[repo()]).await.unwrap();

        assert_eq!(readable, [repo()]);
    }

    #[tokio::test]
    async fn lets_a_collaborator_with_read_access_read_a_private_repository() {
        let (server, forge) = forge().await;
        private_shop(&server).await;
        permission(&server, "ada", "read").await;

        let readable = forge.readable(&ada(), &[repo()]).await.unwrap();

        assert_eq!(readable, [repo()]);
    }

    #[tokio::test]
    async fn hides_a_private_repository_from_an_account_with_no_access() {
        let (server, forge) = forge().await;
        private_shop(&server).await;
        permission(&server, "ada", "none").await;

        let readable = forge.readable(&ada(), &[repo()]).await.unwrap();

        assert_eq!(readable, []);
    }

    #[tokio::test]
    async fn asks_for_the_current_login_of_an_account_renamed_since_it_logged_in() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            BASE,
            200,
            json!({ "full_name": "acme/shop", "default_branch": "main", "private": true }),
        )
        .await;
        respond(
            &server,
            "GET",
            "/user/42",
            200,
            json!({ "id": 42, "login": "ada-lovelace" }),
        )
        .await;
        permission(&server, "ada-lovelace", "write").await;
        permission(&server, "ada", "none").await;

        let readable = forge.readable(&ada(), &[repo()]).await.unwrap();

        assert_eq!(readable, [repo()]);
    }

    #[tokio::test]
    async fn hides_a_repository_the_app_cannot_see() {
        let (server, forge) = forge().await;
        respond(&server, "GET", BASE, 404, json!({ "message": "Not Found" })).await;

        let readable = forge.readable(&ada(), &[repo()]).await.unwrap();

        assert_eq!(readable, []);
    }

    #[tokio::test]
    async fn passes_on_a_failure_worth_retrying() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            BASE,
            502,
            json!({ "message": "bad gateway" }),
        )
        .await;

        let result = forge.readable(&ada(), &[repo()]).await;

        assert!(matches!(result, Err(PortError::Transient(_))));
    }
}
