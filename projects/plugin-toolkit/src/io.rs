pub async fn write_all_and_shutdown<W>(w: &mut W, bytes: &[u8]) -> std::io::Result<()>
where
    W: tokio::io::AsyncWrite + Unpin + ?Sized,
{
    use tokio::io::AsyncWriteExt;
    w.write_all(bytes).await?;
    w.shutdown().await?;
    Ok(())
}
