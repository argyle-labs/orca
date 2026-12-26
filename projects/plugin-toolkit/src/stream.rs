use std::future::poll_fn;
use std::pin::Pin;

use futures_core::Stream;

pub async fn next<S>(stream: &mut S) -> Option<S::Item>
where
    S: Stream + Unpin + ?Sized,
{
    poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await
}
