const GITHUB_HOST: &str = "github.com";
const GITHUB_API_BASE: &str = "https://api.github.com";
const GITHUB_API_VERSION: &str = "2022-11-28";
const GITEA_API_PATH: &str = "/api/v1";
const GITHUB_ENTERPRISE_API_PATH: &str = "/api/v3";
const ACCEPT: &str = "application/vnd.github+json";
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

#[derive::orca_struct(
    args,
    copy,
    eq,
    hash,
    rename_all = "snake_case",
    description = "The forge API a plugin source speaks."
)]
pub enum Forge {
    Gitea,
    Github,
}

fn host_port(web: &url::Url) -> String {
    let host = web.host_str().unwrap_or_default();
    match web.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}

impl Forge {
    fn is_public_github(self, web: &url::Url) -> bool {
        self == Self::Github && web.host_str() == Some(GITHUB_HOST)
    }

    #[must_use]
    pub fn api_base(self, web: &url::Url) -> String {
        let base = web.as_str().trim_end_matches('/');
        match self {
            Self::Gitea => format!("{base}{GITEA_API_PATH}"),
            Self::Github if self.is_public_github(web) => GITHUB_API_BASE.to_owned(),
            Self::Github => format!("{base}{GITHUB_ENTERPRISE_API_PATH}"),
        }
    }

    #[must_use]
    pub fn web_base_of_api(self, api: &str) -> Option<String> {
        let api = api.trim_end_matches('/');
        match self {
            Self::Github if api == GITHUB_API_BASE => Some(format!("https://{GITHUB_HOST}")),
            Self::Github => api
                .strip_suffix(GITHUB_ENTERPRISE_API_PATH)
                .map(str::to_owned),
            Self::Gitea => api.strip_suffix(GITEA_API_PATH).map(str::to_owned),
        }
    }

    #[must_use]
    pub fn takes_shared_token(self, web: &url::Url) -> bool {
        self.is_public_github(web)
    }

    #[must_use]
    pub fn token_hosts(self, web: &url::Url) -> Vec<String> {
        let mut hosts = vec![host_port(web)];
        if let Ok(api) = url::Url::parse(&self.api_base(web)) {
            let api = host_port(&api);
            if !hosts.contains(&api) {
                hosts.push(api);
            }
        }
        hosts
    }
}

#[must_use]
pub fn is_on_hosts(url: &str, hosts: &[String]) -> bool {
    url::Url::parse(url).is_ok_and(|u| hosts.contains(&host_port(&u)))
}

#[must_use]
pub fn repo_api(api: &str, full_name: &str) -> String {
    format!("{api}/repos/{full_name}")
}

#[must_use]
pub fn org_repos(api: &str, org: &str, page_size: usize, page: usize) -> String {
    format!("{api}/orgs/{org}/repos?limit={page_size}&per_page={page_size}&page={page}")
}

#[must_use]
pub fn releases(repo_api: &str, limit: usize, page: usize) -> String {
    format!("{repo_api}/releases?limit={limit}&per_page={limit}&page={page}")
}

#[must_use]
pub fn release_tag(repo_api: &str, tag: &str) -> String {
    format!("{repo_api}/releases/tags/{tag}")
}

#[must_use]
pub fn contents(repo_api: &str, encoded_path: &str) -> String {
    format!("{repo_api}/contents/{encoded_path}")
}

#[must_use]
pub fn request_with(
    client: &net::http::Client,
    url: String,
    token: &str,
) -> net::http::RequestBuilder {
    let r = client
        .get(url)
        .header("Accept", ACCEPT)
        .header("X-GitHub-Api-Version", GITHUB_API_VERSION)
        .header(
            "User-Agent",
            format!("orca/{}", utils::build_info::version()),
        )
        .timeout(REQUEST_TIMEOUT);
    if token.is_empty() { r } else { r.bearer(token) }
}

#[must_use]
pub fn request(url: String, token: &str) -> net::http::RequestBuilder {
    request_with(net::http::shared(), url, token)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn web(raw: &str) -> url::Url {
        url::Url::parse(raw).unwrap()
    }

    #[test]
    fn api_bases_follow_the_forge() {
        assert_eq!(
            Forge::Gitea.api_base(&web("https://forge.test")),
            "https://forge.test/api/v1"
        );
        assert_eq!(
            Forge::Github.api_base(&web("https://github.com")),
            GITHUB_API_BASE
        );
        assert_eq!(
            Forge::Github.api_base(&web("https://ghe.test")),
            "https://ghe.test/api/v3"
        );
        assert_eq!(
            Forge::Gitea.api_base(&web("http://127.0.0.1:9")),
            "http://127.0.0.1:9/api/v1"
        );
    }

    #[test]
    fn an_api_base_maps_back_to_its_web_base() {
        assert_eq!(
            Forge::Github.web_base_of_api(GITHUB_API_BASE).as_deref(),
            Some("https://github.com")
        );
        assert_eq!(
            Forge::Gitea
                .web_base_of_api("https://forge.test/api/v1/")
                .as_deref(),
            Some("https://forge.test")
        );
        assert_eq!(
            Forge::Github
                .web_base_of_api("https://ghe.test/api/v3")
                .as_deref(),
            Some("https://ghe.test")
        );
        assert_eq!(Forge::Gitea.web_base_of_api("https://forge.test"), None);
    }

    #[test]
    fn tokens_stay_on_the_source_hosts() {
        let hub = Forge::Github.token_hosts(&web("https://github.com"));
        assert!(is_on_hosts("https://api.github.com/repos/o/r", &hub));
        assert!(is_on_hosts("https://github.com/o/r", &hub));
        assert!(!is_on_hosts("https://evil.test/o/r", &hub));
        let local = Forge::Gitea.token_hosts(&web("http://127.0.0.1:9"));
        assert!(is_on_hosts("http://127.0.0.1:9/dl", &local));
        assert!(!is_on_hosts("http://127.0.0.1:10/dl", &local));
        assert!(Forge::Github.takes_shared_token(&web("https://github.com")));
        assert!(!Forge::Github.takes_shared_token(&web("https://ghe.test")));
        assert!(!Forge::Gitea.takes_shared_token(&web("https://github.com")));
    }
}
