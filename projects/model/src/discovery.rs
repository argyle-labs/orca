use crate::backend::{LMStudioBackend, OllamaBackend};
use contract::config::Config;
pub use contract::model_backend::TaskKind;
use contract::model_backend::{CatalogQuery, ModelOffer};
use futures_util::future::join_all;
use std::time::Duration;

const PROBE_DEADLINE: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub struct ModelCapabilities {
    pub supports_tools: bool,
    pub is_reasoning: bool,
    pub context_window: usize,
    pub preferred_tasks: Vec<TaskKind>,
    pub rank: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trait {
    Reasoning,
    Qwen,
    Code,
    Small,
    Embed,
}

fn traits_of(id_lower: &str) -> Vec<Trait> {
    let any = |needles: &[&str]| needles.iter().any(|n| id_lower.contains(n));
    [
        (
            any(&[
                "deepseek-r1",
                "/r1-",
                "-r1-",
                "o1-",
                "o3-",
                "-thinking",
                "reasoning",
            ]),
            Trait::Reasoning,
        ),
        (
            id_lower.starts_with("qwen") || id_lower.contains("/qwen"),
            Trait::Qwen,
        ),
        (
            any(&["code", "coder", "codestral", "deepseek-coder", "starcoder"]),
            Trait::Code,
        ),
        (any(&["0.5b", "1b-", "1.5b", "3b-"]), Trait::Small),
        (any(&["embed", "embedding"]), Trait::Embed),
    ]
    .into_iter()
    .filter_map(|(present, t)| present.then_some(t))
    .collect()
}

#[must_use]
pub fn classify_model(id: &str) -> ModelCapabilities {
    let id_lower = id.to_ascii_lowercase();
    let traits = traits_of(&id_lower);
    let has = |t: Trait| traits.contains(&t);
    let supports_tools = if has(Trait::Embed) {
        false
    } else {
        !has(Trait::Reasoning)
    };
    ModelCapabilities {
        supports_tools,
        is_reasoning: has(Trait::Reasoning),
        context_window: context_window_for(&id_lower),
        preferred_tasks: preferred_tasks_for(&traits),
        rank: rank_for(&traits),
    }
}

fn context_window_for(id_lower: &str) -> usize {
    if id_lower.contains("128k") {
        131_072
    } else if id_lower.contains("32k") {
        32_768
    } else if id_lower.contains("16k") {
        16_384
    } else {
        32_768
    }
}

fn preferred_tasks_for(traits: &[Trait]) -> Vec<TaskKind> {
    let has = |t: Trait| traits.contains(&t);
    if has(Trait::Embed) {
        vec![]
    } else if has(Trait::Reasoning) {
        vec![TaskKind::Reasoning, TaskKind::Analysis]
    } else if has(Trait::Code) {
        vec![TaskKind::Coding, TaskKind::ToolUse]
    } else if has(Trait::Qwen) {
        vec![
            TaskKind::ToolUse,
            TaskKind::Coding,
            TaskKind::Chat,
            TaskKind::Analysis,
        ]
    } else {
        vec![TaskKind::Chat, TaskKind::Analysis]
    }
}

fn rank_for(traits: &[Trait]) -> u8 {
    let has = |t: Trait| traits.contains(&t);
    if has(Trait::Embed) {
        255
    } else if has(Trait::Small) {
        50
    } else if has(Trait::Qwen) && !has(Trait::Reasoning) {
        10
    } else if has(Trait::Code) {
        15
    } else if has(Trait::Reasoning) {
        60
    } else {
        30
    }
}

#[derive(Debug, Clone)]
pub struct DiscoveredModel {
    pub id: String,
    pub backend: String,
    pub url: String,
    pub capabilities: ModelCapabilities,
}

pub async fn discover_all(config: &Config) -> Vec<DiscoveredModel> {
    let mut found: Vec<DiscoveredModel> = probe_endpoints(config)
        .await
        .into_iter()
        .filter_map(|probe| probe.models.ok())
        .flatten()
        .collect();
    found.extend(backend_models().await);
    found
}

#[derive(Debug)]
pub enum ProbeError {
    Timeout(Duration),
    Listing(String),
}

impl std::error::Error for ProbeError {}

impl std::fmt::Display for ProbeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Timeout(deadline) => write!(f, "no answer within {deadline:?}"),
            Self::Listing(cause) => f.write_str(cause),
        }
    }
}

#[derive(Debug)]
pub struct EndpointProbe {
    pub backend: String,
    pub url: String,
    pub models: Result<Vec<DiscoveredModel>, ProbeError>,
}

pub async fn probe_endpoints(config: &Config) -> Vec<EndpointProbe> {
    let mut endpoints: Vec<(String, String)> = vec![
        ("lmstudio".into(), config.lmstudio_url.clone()),
        ("ollama".into(), config.ollama_url.clone()),
    ];

    if let Ok(conn) = db::open(&config.db_path)
        && let Ok(providers) = crate::llm::list(&conn)
    {
        for p in providers.into_iter().filter(|p| p.enabled) {
            if !endpoints.iter().any(|(_, u)| u == &p.url) {
                endpoints.push((p.kind, p.url));
            }
        }
    }
    if let Ok(conn) = db::open(&config.db_path)
        && let Ok(models) = db::models::list(&conn)
    {
        for m in models.into_iter().filter(|m| m.enabled) {
            if let Some(url) = m.endpoint.filter(|u| u.starts_with("http"))
                && !endpoints.iter().any(|(_, u)| u == &url)
            {
                endpoints.push((m.provider, url));
            }
        }
    }

    join_all(
        endpoints
            .into_iter()
            .map(|(kind, url)| probe_endpoint(kind, url, PROBE_DEADLINE)),
    )
    .await
}

async fn probe_endpoint(kind: String, url: String, deadline: Duration) -> EndpointProbe {
    let list = async {
        match kind.as_str() {
            "ollama" => OllamaBackend::new(&url, "").list_models().await,
            _ => LMStudioBackend::new(&url, "").list_models().await,
        }
    };
    let models = tokio::time::timeout(deadline, list)
        .await
        .map_or(Err(ProbeError::Timeout(deadline)), |listed| {
            listed.map_err(|e| ProbeError::Listing(format!("{e:#}")))
        })
        .map(|ids| {
            ids.into_iter()
                .filter_map(|id| {
                    let caps = classify_model(&id);
                    if caps.preferred_tasks.is_empty() {
                        return None;
                    }
                    Some(DiscoveredModel {
                        id,
                        backend: kind.clone(),
                        url: url.clone(),
                        capabilities: caps,
                    })
                })
                .collect()
        });
    EndpointProbe {
        backend: kind,
        url,
        models,
    }
}

fn offered(backend: &str, offer: ModelOffer) -> DiscoveredModel {
    DiscoveredModel {
        id: offer.id,
        backend: backend.to_owned(),
        url: String::new(),
        capabilities: ModelCapabilities {
            supports_tools: offer.supports_tools,
            is_reasoning: offer.is_reasoning,
            context_window: offer.context_window,
            preferred_tasks: offer.preferred_tasks,
            rank: offer.rank,
        },
    }
}

pub async fn backend_models() -> Vec<DiscoveredModel> {
    let backends = contract::model_backend::backends();
    let catalogs = join_all(backends.iter().map(|backend| async move {
        let offers = tokio::time::timeout(PROBE_DEADLINE, backend.catalog(CatalogQuery {}))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        offers
            .into_iter()
            .map(|offer| offered(backend.name(), offer))
            .collect::<Vec<_>>()
    }))
    .await;
    catalogs.into_iter().flatten().collect()
}

#[must_use]
pub fn select_for_task(models: &[DiscoveredModel], task: TaskKind) -> Option<&DiscoveredModel> {
    if models.is_empty() {
        return None;
    }
    models.iter().min_by_key(|m| {
        let tools_penalty: u16 = if task == TaskKind::ToolUse && !m.capabilities.supports_tools {
            1000
        } else {
            0
        };
        let task_match: u16 = if m.capabilities.preferred_tasks.contains(&task) {
            0
        } else {
            100
        };
        let rank: u16 = u16::from(m.capabilities.rank);

        tools_penalty + task_match + rank
    })
}

#[must_use]
pub fn to_config_model(discovered: &DiscoveredModel) -> contract::config::Model {
    match discovered.backend.as_str() {
        "ollama" => contract::config::Model::Ollama {
            id: discovered.id.clone(),
            url: discovered.url.clone(),
        },
        "lmstudio" => contract::config::Model::LMStudio {
            id: discovered.id.clone(),
            url: discovered.url.clone(),
        },
        backend if discovered.url.is_empty() => contract::config::Model::Backend {
            backend: backend.to_owned(),
            id: discovered.id.clone(),
        },
        _ => contract::config::Model::LMStudio {
            id: discovered.id.clone(),
            url: discovered.url.clone(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_backend_that_never_answers_is_unreachable_at_the_deadline() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let probe = probe_endpoint("ollama".into(), url, Duration::ZERO).await;
        assert!(matches!(
            probe.models,
            Err(ProbeError::Timeout(d)) if d == Duration::ZERO
        ));
        drop(listener);
    }

    #[test]
    fn qwen_chat_preferred_for_tool_use() {
        let caps = classify_model("qwen/qwen3-8b");
        assert!(caps.supports_tools);
        assert!(!caps.is_reasoning);
        assert_eq!(caps.preferred_tasks[0], TaskKind::ToolUse);
        assert_eq!(caps.rank, 10);
    }

    #[test]
    fn deepseek_r1_is_reasoning_no_tools() {
        let caps = classify_model("deepseek-r1-distill-qwen-14b");
        assert!(caps.is_reasoning);
        assert!(!caps.supports_tools);
        assert!(caps.preferred_tasks.contains(&TaskKind::Reasoning));
        assert!(!caps.preferred_tasks.contains(&TaskKind::ToolUse));
        assert!(caps.rank >= 50);
    }

    #[test]
    fn embed_model_excluded() {
        let caps = classify_model("nomic-embed-text");
        assert!(caps.preferred_tasks.is_empty());
        assert!(!caps.supports_tools);
        assert_eq!(caps.rank, 255);
    }

    #[test]
    fn code_model_preferred_for_coding() {
        let caps = classify_model("codestral-22b");
        assert!(caps.preferred_tasks.contains(&TaskKind::Coding));
        assert!(caps.preferred_tasks.contains(&TaskKind::ToolUse));
        assert!(caps.rank < 30);
    }

    #[test]
    fn small_model_deprioritized() {
        let caps = classify_model("qwen2.5-0.5b-instruct");
        assert!(
            caps.rank >= 50,
            "small model should rank low, got {}",
            caps.rank
        );
    }

    #[test]
    fn o1_style_model_is_reasoning() {
        let caps = classify_model("o1-mini");
        assert!(caps.is_reasoning);
    }

    #[test]
    fn thinking_model_is_reasoning() {
        let caps = classify_model("qwen3-thinking-14b");
        assert!(caps.is_reasoning);
        assert!(!caps.supports_tools);
    }

    #[test]
    fn context_window_128k_parsed() {
        let caps = classify_model("llama-3.1-8b-128k");
        assert_eq!(caps.context_window, 131_072);
    }

    fn make_model(id: &str, backend: &str) -> DiscoveredModel {
        DiscoveredModel {
            id: id.to_owned(),
            backend: backend.to_owned(),
            url: String::new(),
            capabilities: classify_model(id),
        }
    }

    #[test]
    fn empty_list_returns_none() {
        assert!(select_for_task(&[], TaskKind::Chat).is_none());
    }

    #[test]
    fn single_model_always_selected() {
        let models = vec![make_model("some-model", "lmstudio")];
        assert!(select_for_task(&models, TaskKind::Chat).is_some());
    }

    #[test]
    fn tool_use_prefers_tool_capable_model() {
        let models = vec![
            make_model("deepseek-r1-14b", "lmstudio"),
            make_model("qwen/qwen3-8b", "lmstudio"),
        ];
        let selected = select_for_task(&models, TaskKind::ToolUse).unwrap();
        assert_eq!(
            selected.id, "qwen/qwen3-8b",
            "reasoning model should not be selected for tool use"
        );
    }

    #[test]
    fn reasoning_task_prefers_reasoning_model() {
        let models = vec![
            make_model("qwen/qwen3-8b", "lmstudio"),
            make_model("deepseek-r1-14b", "lmstudio"),
        ];
        let selected = select_for_task(&models, TaskKind::Reasoning).unwrap();
        assert_eq!(
            selected.id, "deepseek-r1-14b",
            "should prefer reasoning model for reasoning tasks"
        );
    }

    #[test]
    fn coding_task_prefers_code_model_over_generic() {
        let models = vec![
            make_model("llama3-8b", "lmstudio"),
            make_model("codestral-22b", "lmstudio"),
        ];
        let selected = select_for_task(&models, TaskKind::Coding).unwrap();
        assert_eq!(selected.id, "codestral-22b");
    }

    #[test]
    fn an_offered_model_keeps_the_capabilities_its_backend_gave() {
        let model = offered(
            "remote",
            ModelOffer {
                id: "big".into(),
                supports_tools: true,
                is_reasoning: false,
                context_window: 200_000,
                preferred_tasks: vec![TaskKind::ToolUse],
                rank: 5,
            },
        );
        let models = vec![make_model("tiny-llm-1b", "lmstudio"), model];
        let selected = select_for_task(&models, TaskKind::ToolUse).unwrap();
        assert_eq!(selected.backend, "remote");
        assert_eq!(selected.capabilities.context_window, 200_000);
    }

    #[test]
    fn qwen_beats_generic_chat_model_for_tools() {
        let models = vec![
            make_model("mistral-7b", "lmstudio"),
            make_model("qwen/qwen3-14b", "lmstudio"),
        ];
        let selected = select_for_task(&models, TaskKind::ToolUse).unwrap();
        assert_eq!(selected.id, "qwen/qwen3-14b");
    }

    #[test]
    fn reasoning_model_still_selected_when_only_option() {
        let models = vec![make_model("deepseek-r1-14b", "lmstudio")];
        let selected = select_for_task(&models, TaskKind::ToolUse).unwrap();
        assert_eq!(selected.id, "deepseek-r1-14b");
    }

    #[test]
    fn task_kind_parse_round_trip() {
        for kind in [
            TaskKind::Coding,
            TaskKind::Reasoning,
            TaskKind::ToolUse,
            TaskKind::Analysis,
            TaskKind::Chat,
        ] {
            assert_eq!(TaskKind::parse(kind.as_str()), Some(kind));
        }
    }

    #[test]
    fn task_kind_parse_unknown_returns_none() {
        assert_eq!(TaskKind::parse("unknown_task"), None);
    }

    #[test]
    fn a_plugin_backend_maps_to_a_backend_model() {
        let d = make_model("big", "remote");
        let m = to_config_model(&d);
        assert!(
            matches!(m, contract::config::Model::Backend { ref backend, ref id } if backend == "remote" && id == "big")
        );
    }

    #[tokio::test]
    async fn no_registered_backend_offers_nothing() {
        assert!(
            backend_models()
                .await
                .iter()
                .all(|m| m.backend != "no-such-backend")
        );
    }

    #[test]
    fn lmstudio_backend_maps_to_lmstudio_model() {
        let d = make_model("qwen/qwen3-8b", "lmstudio");
        let m = to_config_model(&d);
        assert!(
            matches!(m, contract::config::Model::LMStudio { ref id, .. } if id == "qwen/qwen3-8b")
        );
    }

    #[test]
    fn ollama_backend_maps_to_ollama_model() {
        let d = make_model("some-model", "ollama");
        let m = to_config_model(&d);
        assert!(matches!(m, contract::config::Model::Ollama { ref id, .. } if id == "some-model"));
    }
}
