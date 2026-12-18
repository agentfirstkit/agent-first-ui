use crate::{Error, Result};

/// Send a close request, stopping at the response headers.
pub async fn close_session(access_url_secret: &str, dialer: &dyn super::Dialer) -> Result<u16> {
    let url = crate::session_control_url(access_url_secret, crate::UiSessionControl::End)
        .ok_or(Error::EndpointInvalid)?;
    let (status, _) = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        request(dialer, &url, hyper::Method::POST, None),
    )
    .await
    .map_err(|_| Error::SessionCloseTimeout)??;
    Ok(status.as_u16())
}

/// Fetch a bounded session resource or send a bodyless control request.
/// The caller supplies an authorized target and a dialer for that registration.
/// Redirects are returned to the caller and never followed. Dropping this future
/// closes the connection, including while waiting for a response body.
pub async fn session_request(
    dialer: &dyn super::Dialer,
    url: &url::Url,
    method: hyper::Method,
    limit: usize,
) -> Result<(hyper::StatusCode, Vec<u8>)> {
    request(dialer, url, method, Some(limit)).await
}

async fn request(
    dialer: &dyn super::Dialer,
    url: &url::Url,
    method: hyper::Method,
    limit: Option<usize>,
) -> Result<(hyper::StatusCode, Vec<u8>)> {
    use axum::body::Body;
    use futures_util::StreamExt;

    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || !matches!(method, hyper::Method::GET | hyper::Method::POST)
    {
        return Err(Error::EndpointInvalid);
    }
    let request = hyper::Request::builder()
        .method(method)
        .uri(&url[url::Position::BeforePath..])
        .header(hyper::header::HOST, url.authority())
        .body(Body::empty())
        .map_err(|_| Error::EndpointInvalid)?;
    let stream = dialer.dial(&url.origin()).await.map_err(|e| match e {
        super::DialError::Rejected(_) => Error::EndpointDenied,
        super::DialError::Transient(_) => Error::TransportUnavailable,
    })?;
    let (mut sender, connection) = hyper::client::conn::http1::Builder::new()
        .max_buf_size(8192)
        .handshake(hyper_util::rt::TokioIo::new(stream))
        .await
        .map_err(|_| Error::TransportInterrupted)?;
    let exchange = async {
        let response = sender
            .send_request(request)
            .await
            .map_err(|_| Error::TransportInterrupted)?;
        let status = response.status();
        if !(100..=599).contains(&status.as_u16()) {
            return Err(Error::TransportInterrupted);
        }
        let Some(limit) = limit else {
            return Ok((status, vec![]));
        };
        let mut body = Body::new(response.into_body()).into_data_stream();
        let mut bytes = Vec::new();
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|_| Error::TransportInterrupted)?;
            if chunk.len() > limit - bytes.len() {
                return Err(Error::TransportLimit);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok((status, bytes))
    };
    tokio::pin!(exchange);
    tokio::select! {
        result = &mut exchange => result,
        _ = connection => exchange.await,
    }
}
