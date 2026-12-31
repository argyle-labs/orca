#[derive::orca_struct(no_schema, copy, eq, hash)]
pub enum ContentType {
    #[orca(rename = "application/json")]
    Json,
    #[orca(rename = "text/plain")]
    Text,
    #[orca(rename = "application/octet-stream")]
    OctetStream,
    #[orca(rename = "application/xml")]
    Xml,
    #[orca(rename = "application/x-www-form-urlencoded")]
    Form,
    #[orca(rename = "text/html")]
    Html,
    #[orca(rename = "text/css")]
    Css,
    #[orca(rename = "multipart/form-data")]
    Multipart,
}
