#[orca::object(
    no_schema,
    eq,
    verbatim,
    replicate(
        crate = ::orca,
        table = "endpoints",
        mutable = "name,routes,enabled,auth_principal,insecure,updated_at,config",
        unique = "provider,name",
    )
)]
#[derive(orca::SqlRow)]
#[sql(table = "endpoints", key = "id")]
pub struct EndpointRecord {
    pub id: String,
    pub provider: String,
    pub name: String,
    pub routes: String,
    pub enabled: bool,
    pub auth_principal: Option<String>,
    pub insecure: Option<bool>,
    pub created_at: Option<String>,
    pub updated_at: Option<i64>,
    pub config: String,
}
