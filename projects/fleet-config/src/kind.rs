use utils::schemars::{Schema, schema_for};
use utils::serde::de::DeserializeOwned;

use crate::app::{AppFile, EnvironmentFile};
use crate::doc::{DocDiagnostics, DocName, parse_doc};
use crate::fleet::FleetFile;
use crate::network::{AccessPointFile, ClientFile, DeviceFile, NetworksFile, SwitchFile};
use crate::power::{ShutdownFile, UpsFile};
use crate::storage::{BackupPolicyFile, BackupTargetFile, BackupTypeFile, DatasetFile};
use crate::system::{ClusterFile, PluginFile, SystemFile, WorkloadFile};

fn decode<T: DeserializeOwned>(
    doc: DocName,
    source: &str,
    wrap: fn(T) -> Document,
) -> Result<Document, DocDiagnostics> {
    parse_doc(doc, source).map(wrap)
}

macro_rules! file_kinds {
    ($($kind:ident => $file:ty),+ $(,)?) => {
        #[derive::orca_struct(copy, eq, ord, hash, rename_all = "kebab-case")]
        pub enum TreeFileKind {
            $($kind,)+
        }

        #[derive(Debug, Clone, PartialEq)]
        pub enum Document {
            $($kind($file),)+
        }

        impl TreeFileKind {
            pub const ALL: &[Self] = &[$(Self::$kind,)+];

            pub fn parse(self, source: &str) -> Result<Document, DocDiagnostics> {
                match self {
                    $(Self::$kind => decode(DocName(stringify!($kind)), source, Document::$kind),)+
                }
            }

            #[must_use]
            pub fn schema(self) -> Schema {
                match self {
                    $(Self::$kind => schema_for!($file),)+
                }
            }
        }

        impl Document {
            #[must_use]
            pub const fn kind(&self) -> TreeFileKind {
                match self {
                    $(Self::$kind(_) => TreeFileKind::$kind,)+
                }
            }
        }
    };
}

file_kinds! {
    Fleet => FleetFile,
    Networks => NetworksFile,
    Cluster => ClusterFile,
    System => SystemFile,
    Workload => WorkloadFile,
    Plugin => PluginFile,
    Dataset => DatasetFile,
    BackupTarget => BackupTargetFile,
    BackupType => BackupTypeFile,
    BackupPolicy => BackupPolicyFile,
    Ups => UpsFile,
    Shutdown => ShutdownFile,
    Switch => SwitchFile,
    AccessPoint => AccessPointFile,
    Device => DeviceFile,
    Client => ClientFile,
    App => AppFile,
    Environment => EnvironmentFile,
}
