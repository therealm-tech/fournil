//! Who reads the UI: an OAuth application of the instance for the person's identity, and read
//! access asked with the bot's token.

use domain::ports::forge::{Accounts, AuthorizationGrant, AuthorizationRequest, ForgeAccount};
use domain::ports::{PortError, PortResult};
use domain::repo::{ForgeId, RepoRef};
use domain::secret::Secret;
use serde::Deserialize;
use tracing::debug;

use crate::GitlabForge;
use crate::api::GitlabError;
use crate::model::{Member, ProjectVisibility, REPORTER, User};
use crate::transport::{PersonalRequest, Transport};

/// The answer of the token endpoint. Not `Debug`: it holds the person's token.
#[derive(Deserialize)]
struct TokenAnswer {
    access_token: String,
}

impl<T: Transport> GitlabForge<T> {
    fn own(&self, forge: &ForgeId) -> PortResult<()> {
        if *forge == self.forge {
            Ok(())
        } else {
            Err(GitlabError::WrongForge(forge.to_string(), self.forge.to_string()).into())
        }
    }

    /// Whether the account reads the project: anyone does a public one whose issues, code
    /// and merge requests are public too; otherwise a reporter or above, direct or inherited.
    /// An internal project counts as private: the instance's external users do not see it,
    /// and fournil cannot tell who they are.
    async fn reads(&self, repo: &RepoRef, account: &ForgeAccount) -> PortResult<bool> {
        let project = self.project(repo)?;
        let visibility: ProjectVisibility = self.api.get(&project, &[]).await?;
        if visibility.is_public() {
            return Ok(true);
        }
        let member: Option<Member> = self
            .api
            .get_optional(&format!("{project}/members/all/{}", account.id), &[])
            .await?;
        Ok(member.is_some_and(|m| {
            m.access_level >= REPORTER && m.state.as_deref().is_none_or(|s| s == "active")
        }))
    }
}

impl<T: Transport> Accounts for GitlabForge<T> {
    /// `read_user` is the narrowest scope that reads who the person is.
    fn authorization_url(
        &self,
        forge: &ForgeId,
        request: &AuthorizationRequest,
    ) -> PortResult<String> {
        self.own(forge)?;
        let web_url = self.directory.web_url(&self.forge).ok_or_else(|| {
            GitlabError::Unsupported(format!("no web URL for the forge `{}`", self.forge))
        })?;
        let url = reqwest::Url::parse_with_params(
            &format!("{web_url}/oauth/authorize"),
            [
                ("client_id", request.client_id.as_str()),
                ("redirect_uri", &request.redirect_uri),
                ("response_type", "code"),
                ("state", &request.state),
                ("scope", "read_user"),
                ("code_challenge", &request.code_challenge),
                ("code_challenge_method", "S256"),
            ],
        )
        .map_err(|e| GitlabError::Unsupported(e.to_string()))?;
        Ok(url.into())
    }

    async fn redeem(&self, forge: &ForgeId, grant: &AuthorizationGrant) -> PortResult<Secret> {
        self.own(forge)?;
        let request = PersonalRequest::Redeem(vec![
            ("grant_type", Secret::new("authorization_code")),
            ("client_id", Secret::new(grant.client_id.clone())),
            ("client_secret", grant.client_secret.clone()),
            ("code", grant.code.clone()),
            ("redirect_uri", Secret::new(grant.redirect_uri.clone())),
            ("code_verifier", grant.code_verifier.clone()),
        ]);
        let response = match self.api.personal(request).await {
            Ok(response) => response,
            // GitLab answers a code it refuses with a 400 and an OAuth `error`.
            Err(PortError::Other(error)) => {
                return Err(PortError::Denied(format!(
                    "the authorization code was refused: {error}"
                )));
            }
            Err(error) => return Err(error),
        };
        // serde's message may quote the body, and the body holds the token.
        let answer: TokenAnswer = serde_json::from_str(&response.body)
            .map_err(|_| GitlabError::Unsupported("the token endpoint answered no token".into()))?;
        debug!(forge = %self.forge, "redeemed an authorization code");
        Ok(Secret::new(answer.access_token))
    }

    async fn identify(&self, forge: &ForgeId, token: &Secret) -> PortResult<ForgeAccount> {
        self.own(forge)?;
        let response = self
            .api
            .personal(PersonalRequest::CurrentUser(token.clone()))
            .await?;
        let user: User =
            serde_json::from_str(&response.body).map_err(|source| GitlabError::Decode {
                target: "GET user".into(),
                source,
            })?;
        debug!(forge = %self.forge, login = %user.username, "read whose token it is");
        Ok(ForgeAccount {
            forge: self.forge.clone(),
            id: user.id,
            login: user.username,
        })
    }

    async fn readable(
        &self,
        account: &ForgeAccount,
        repositories: &[RepoRef],
    ) -> PortResult<Vec<RepoRef>> {
        self.own(&account.forge)?;
        let mut readable = Vec::new();
        for repo in repositories {
            match self.reads(repo, account).await {
                Ok(true) => readable.push(repo.clone()),
                Ok(false) => {}
                Err(error @ (PortError::NotFound(_) | PortError::Denied(_))) => {
                    debug!(%repo, %error, "the bot cannot tell who reads the project");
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

    /// Reading the project with the token needs the `read_api` scope: `read_user` and
    /// `read_repository` alone read no project through the API.
    async fn readable_with(
        &self,
        forge: &ForgeId,
        token: &Secret,
        repositories: &[RepoRef],
    ) -> PortResult<Vec<RepoRef>> {
        self.own(forge)?;
        let mut readable = Vec::new();
        for repo in repositories {
            let request = PersonalRequest::Project {
                path: self.project(repo)?,
                token: token.clone(),
            };
            match self.api.personal(request).await {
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

    use super::*;
    use crate::api::tests::{Route, route};
    use crate::test_support::{PROJECT, forge, shop};
    use crate::transport::{MockTransport, Response};

    fn corp() -> ForgeId {
        ForgeId("corp".into())
    }

    fn ada() -> ForgeAccount {
        ForgeAccount {
            forge: corp(),
            id: 7,
            login: "ada".into(),
        }
    }

    fn private_project() -> Route {
        route(
            &format!("GET {PROJECT}"),
            json!({"visibility": "private", "issues_access_level": "enabled",
                   "repository_access_level": "enabled", "merge_requests_access_level": "enabled"}),
        )
    }

    fn member(level: u32, state: &str) -> Route {
        route(
            &format!("GET {PROJECT}/members/all/7"),
            json!({"access_level": level, "state": state}),
        )
    }

    /// A forge whose transport answers the one personal request it is sent with `status` and
    /// `body`, after `check` accepts the request.
    fn answering_personally(
        check: impl Fn(&PersonalRequest) -> bool + Send + 'static,
        status: u16,
        body: &serde_json::Value,
    ) -> GitlabForge<MockTransport> {
        let mut transport = MockTransport::new();
        let body = body.to_string();
        transport
            .expect_send_personal()
            .withf(check)
            .times(1)
            .returning(move |_| {
                let response = Response {
                    status,
                    body: body.clone(),
                    ..Response::default()
                };
                Box::pin(async move { Ok(response) })
            });
        GitlabForge::with_transport(
            corp(),
            Secret::new("glpat-test"),
            forge(Vec::new()).directory.clone(),
            transport,
        )
    }

    fn grant() -> AuthorizationGrant {
        AuthorizationGrant {
            client_id: "app-id".into(),
            client_secret: Secret::new("client-secret"),
            code: Secret::new("the-code"),
            redirect_uri: "https://ui.example/auth/corp/callback".into(),
            code_verifier: Secret::new("the-verifier"),
        }
    }

    #[test]
    fn sends_the_browser_to_the_instance_asking_only_to_read_the_user() {
        let forge = forge(Vec::new());
        let request = AuthorizationRequest {
            client_id: "app-id".into(),
            redirect_uri: "https://ui.example/auth/corp/callback".into(),
            state: "st".into(),
            code_challenge: "ch".into(),
        };

        let url = forge.authorization_url(&corp(), &request).unwrap();

        assert_eq!(
            url,
            "https://gitlab.corp.example/oauth/authorize?client_id=app-id&redirect_uri=https%3A%2F%2Fui.example%2Fauth%2Fcorp%2Fcallback&response_type=code&state=st&scope=read_user&code_challenge=ch&code_challenge_method=S256"
        );
    }

    #[tokio::test]
    async fn redeems_a_code_with_its_pkce_verifier() {
        let forge = answering_personally(
            |r| {
                matches!(r, PersonalRequest::Redeem(form) if form.iter().any(|(k, v)| {
                    *k == "code_verifier" && v.expose() == "the-verifier"
                }))
            },
            200,
            &json!({"access_token": "oauth-person", "token_type": "Bearer"}),
        );

        let token = forge.redeem(&corp(), &grant()).await.unwrap();

        assert_eq!(token.expose(), "oauth-person");
    }

    #[tokio::test]
    async fn reports_a_code_gitlab_refuses_as_denied() {
        let forge = answering_personally(
            |_| true,
            400,
            &json!({"error": "invalid_grant", "error_description": "The provided authorization grant is invalid"}),
        );

        let result = forge.redeem(&corp(), &grant()).await;

        assert!(
            matches!(&result, Err(PortError::Denied(m)) if m.contains("invalid_grant")),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn reads_the_account_a_token_belongs_to_with_that_token() {
        let forge = answering_personally(
            |r| matches!(r, PersonalRequest::CurrentUser(t) if t.expose() == "oauth-person"),
            200,
            &json!({"id": 7, "username": "ada", "state": "active"}),
        );

        let account = forge
            .identify(&corp(), &Secret::new("oauth-person"))
            .await
            .unwrap();

        assert_eq!(account, ada());
    }

    #[tokio::test]
    async fn reads_a_project_the_token_itself_reads() {
        let forge = answering_personally(
            |r| {
                matches!(r, PersonalRequest::Project { path, token }
                    if path == "projects/acme%2Fshop" && token.expose() == "glpat-reader")
            },
            200,
            &json!({"id": 1, "path_with_namespace": "acme/shop"}),
        );

        let readable = forge
            .readable_with(&corp(), &Secret::new("glpat-reader"), &[shop()])
            .await
            .unwrap();

        assert_eq!(readable, [shop()]);
    }

    #[tokio::test]
    async fn reads_nothing_with_a_token_without_the_scope_to_read_projects() {
        let forge = answering_personally(|_| true, 403, &json!({"error": "insufficient_scope"}));

        let readable = forge
            .readable_with(&corp(), &Secret::new("oauth-read-user"), &[shop()])
            .await
            .unwrap();

        assert_eq!(readable, Vec::<RepoRef>::new());
    }

    #[tokio::test]
    async fn refuses_a_token_gitlab_does_not_know() {
        let forge = answering_personally(|_| true, 401, &json!({"message": "401 Unauthorized"}));

        let result = forge.identify(&corp(), &Secret::new("expired")).await;

        assert!(matches!(result, Err(PortError::Denied(_))));
    }

    #[tokio::test]
    async fn lets_any_account_read_a_public_project_whose_parts_are_public() {
        let forge = forge(vec![route(
            &format!("GET {PROJECT}"),
            json!({"visibility": "public", "issues_access_level": "enabled",
                   "repository_access_level": "enabled", "merge_requests_access_level": "enabled"}),
        )]);

        let readable = forge.readable(&ada(), &[shop()]).await.unwrap();

        assert_eq!(readable, [shop()]);
    }

    #[tokio::test]
    async fn asks_for_membership_on_a_public_project_whose_code_is_private() {
        let forge = forge(vec![
            route(
                &format!("GET {PROJECT}"),
                json!({"visibility": "public", "issues_access_level": "enabled",
                       "repository_access_level": "private", "merge_requests_access_level": "private"}),
            ),
            route(
                &format!("GET {PROJECT}/members/all/7"),
                json!({"message": "404 Not found"}),
            )
            .status(404),
        ]);

        let readable = forge.readable(&ada(), &[shop()]).await.unwrap();

        assert_eq!(readable, []);
    }

    #[tokio::test]
    async fn lets_a_reporter_read_a_private_project() {
        let forge = forge(vec![private_project(), member(20, "active")]);

        let readable = forge.readable(&ada(), &[shop()]).await.unwrap();

        assert_eq!(readable, [shop()]);
    }

    #[tokio::test]
    async fn hides_a_private_project_from_a_guest() {
        let forge = forge(vec![private_project(), member(10, "active")]);

        let readable = forge.readable(&ada(), &[shop()]).await.unwrap();

        assert_eq!(readable, []);
    }

    #[tokio::test]
    async fn hides_a_private_project_from_a_member_awaiting_approval() {
        let forge = forge(vec![private_project(), member(30, "awaiting")]);

        let readable = forge.readable(&ada(), &[shop()]).await.unwrap();

        assert_eq!(readable, []);
    }

    #[tokio::test]
    async fn hides_a_project_the_bot_cannot_see() {
        let forge = forge(vec![
            route(
                &format!("GET {PROJECT}"),
                json!({"message": "404 Project Not Found"}),
            )
            .status(404),
        ]);

        let readable = forge.readable(&ada(), &[shop()]).await.unwrap();

        assert_eq!(readable, []);
    }
}
