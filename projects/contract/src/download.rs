use std::sync::Arc;
use utils::json::JsonRpcValue;
use utils::op_wire::{decode_args, encode_reply, op_error, op_failed};

use anyhow::Result;

use crate::BoxFuture;
use crate::paging::{Page, PageParams};

#[orca_macros::object(copy, eq, rename_all = "snake_case")]
pub enum DownloadState {
    Queued,
    Downloading,
    Paused,
    #[orca(description = "Verifying, repairing or unpacking after transfer.")]
    Processing,
    #[orca(description = "Finished and still uploading to peers.")]
    Seeding,
    Completed,
    Failed,
}

#[orca_macros::object(eq, description = "One download client's queue and history.")]
pub struct QueueQuery {
    #[orca(default, description = "Matched server-side against download names.")]
    pub search: Option<String>,
    #[orca(default)]
    pub category: Option<String>,
    #[orca(flatten)]
    pub page: PageParams,
}

#[orca_macros::object(eq)]
pub struct Download {
    #[orca(description = "Id the client gave the download, e.g. an info hash or queue slot.")]
    pub download_id: String,
    pub name: String,
    pub state: DownloadState,
    #[orca(default)]
    pub category: Option<String>,
    pub size_bytes: u64,
    pub remaining_bytes: u64,
    #[orca(default)]
    pub save_path: Option<String>,
    #[orca(default)]
    pub error: Option<String>,
}

#[orca_macros::object(eq, description = "A download to hand to the client.")]
pub struct DownloadDraft {
    #[orca(description = "A magnet, torrent or NZB URL the client fetches itself.")]
    pub source: String,
    #[orca(default)]
    pub category: Option<String>,
    #[orca(default, description = "Overrides the category's save path.")]
    pub save_path: Option<String>,
    #[orca(default)]
    pub paused: bool,
}

#[orca_macros::object(eq)]
pub struct DownloadRemoval {
    pub download_id: String,
    #[orca(default, description = "Also delete the downloaded files.")]
    pub delete_data: bool,
}

#[orca_macros::object(eq, description = "A category routes finished downloads to a path.")]
pub struct DownloadCategory {
    pub name: String,
    #[orca(default)]
    pub save_path: Option<String>,
}

#[orca_macros::object(eq)]
pub struct CategoryRef {
    pub name: String,
}

#[orca_macros::object(
    eq,
    description = "Where the client writes in-progress and finished downloads."
)]
pub struct DownloadPaths {
    pub complete: std::path::PathBuf,
    #[orca(default)]
    pub incomplete: Option<std::path::PathBuf>,
}

#[orca_macros::seam(
    description = "Reads and edits a download client's queue, categories and paths.",
    domain = "download",
    register = register_host,
    deregister = deregister_host,
)]
pub trait DownloadHost: Send + Sync {
    fn name(&self) -> &str;

    fn list_queue(&self, query: QueueQuery) -> BoxFuture<'_, Result<Page<Download>>>;

    fn add_download(&self, draft: DownloadDraft) -> BoxFuture<'_, Result<Download>>;

    fn remove_download(&self, removal: DownloadRemoval) -> BoxFuture<'_, Result<()>>;

    fn list_categories(&self) -> BoxFuture<'_, Result<Vec<DownloadCategory>>>;

    fn set_category(&self, category: DownloadCategory) -> BoxFuture<'_, Result<DownloadCategory>>;

    fn delete_category(&self, category: CategoryRef) -> BoxFuture<'_, Result<()>>;

    fn paths(&self) -> BoxFuture<'_, Result<DownloadPaths>>;

    fn set_paths(&self, paths: DownloadPaths) -> BoxFuture<'_, Result<DownloadPaths>>;
}

impl crate::host_registry::Named for dyn DownloadHost {
    fn host_name(&self) -> &str {
        self.name()
    }
}

static GLOBAL: crate::host_registry::HostRegistry<dyn DownloadHost> =
    crate::host_registry::HostRegistry::new("download", "no download client registered");

pub fn register_host(host: Arc<dyn DownloadHost>) {
    GLOBAL.register(host);
}

pub fn hosts() -> Vec<Arc<dyn DownloadHost>> {
    GLOBAL.all()
}

pub fn deregister_host(name: &str) -> bool {
    GLOBAL.deregister(name)
}

pub fn select_host(name: Option<&str>) -> Result<Arc<dyn DownloadHost>> {
    GLOBAL.select(name)
}

pub async fn dispatch_op(
    host: &dyn DownloadHost,
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    match op {
        DownloadHostSeam::LIST_QUEUE => encode_reply(
            &host
                .list_queue(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        DownloadHostSeam::ADD_DOWNLOAD => encode_reply(
            &host
                .add_download(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        DownloadHostSeam::REMOVE_DOWNLOAD => encode_reply(
            &host
                .remove_download(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        DownloadHostSeam::LIST_CATEGORIES => {
            encode_reply(&host.list_categories().await.map_err(op_failed)?)
        }
        DownloadHostSeam::SET_CATEGORY => encode_reply(
            &host
                .set_category(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        DownloadHostSeam::DELETE_CATEGORY => encode_reply(
            &host
                .delete_category(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        DownloadHostSeam::PATHS => encode_reply(&host.paths().await.map_err(op_failed)?),
        DownloadHostSeam::SET_PATHS => encode_reply(
            &host
                .set_paths(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        other => Err(op_error(format!("unknown download op: {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Client;

    impl DownloadHost for Client {
        fn name(&self) -> &'static str {
            "download-wire"
        }

        fn list_queue(&self, query: QueueQuery) -> BoxFuture<'_, Result<Page<Download>>> {
            Box::pin(async move { Ok(Page::from_slice(Vec::new(), &query.page)) })
        }

        fn add_download(&self, draft: DownloadDraft) -> BoxFuture<'_, Result<Download>> {
            Box::pin(async move {
                Ok(Download {
                    download_id: "d1".to_owned(),
                    name: draft.source,
                    state: if draft.paused {
                        DownloadState::Paused
                    } else {
                        DownloadState::Queued
                    },
                    category: draft.category,
                    size_bytes: 0,
                    remaining_bytes: 0,
                    save_path: draft.save_path,
                    error: None,
                })
            })
        }

        fn remove_download(&self, _removal: DownloadRemoval) -> BoxFuture<'_, Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn list_categories(&self) -> BoxFuture<'_, Result<Vec<DownloadCategory>>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn set_category(
            &self,
            category: DownloadCategory,
        ) -> BoxFuture<'_, Result<DownloadCategory>> {
            Box::pin(async move { Ok(category) })
        }

        fn delete_category(&self, _category: CategoryRef) -> BoxFuture<'_, Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn paths(&self) -> BoxFuture<'_, Result<DownloadPaths>> {
            Box::pin(async {
                Ok(DownloadPaths {
                    complete: "/downloads".into(),
                    incomplete: None,
                })
            })
        }

        fn set_paths(&self, paths: DownloadPaths) -> BoxFuture<'_, Result<DownloadPaths>> {
            Box::pin(async move { Ok(paths) })
        }
    }

    #[tokio::test]
    async fn download_ops_round_trip_through_the_op_wire() {
        let added = dispatch_op(
            &Client,
            DownloadHostSeam::ADD_DOWNLOAD,
            serde_json::json!({ "source": "magnet:?xt=urn:btih:x", "paused": true }),
        )
        .await
        .unwrap();
        let added: Download = serde_json::from_value(added).unwrap();
        assert_eq!(added.state, DownloadState::Paused);
        let paths = dispatch_op(&Client, DownloadHostSeam::PATHS, serde_json::Value::Null)
            .await
            .unwrap();
        let paths: DownloadPaths = serde_json::from_value(paths).unwrap();
        assert_eq!(paths.complete, std::path::Path::new("/downloads"));
    }
}
