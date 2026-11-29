//! Native `reqwest`-backed [`HttpClient`] implementation for [`discord_http_core::followup::FollowupClient`].

use discord_http_core::followup::{HttpClient, HttpMethod, HttpRequest, HttpResponse};
use http::header::{HeaderName, HeaderValue};

/// Errors returned by [`ReqwestHttpClient`].
#[derive(Debug, thiserror::Error)]
pub enum ReqwestClientError {
    #[error("invalid HTTP header name '{name}': {source}")]
    InvalidHeaderName {
        name: String,
        #[source]
        source: http::header::InvalidHeaderName,
    },
    #[error("invalid HTTP header value for '{name}': {source}")]
    InvalidHeaderValue {
        name: String,
        #[source]
        source: http::header::InvalidHeaderValue,
    },
    #[error(transparent)]
    Reqwest(#[from] reqwest::Error),
}

/// [`HttpClient`] backed by [`reqwest::Client`].
///
/// The future returned by [`HttpClient::execute`] is `Send`, making it safe to use inside
/// `tokio::spawn` deferred tasks.
#[derive(Debug, Clone, Default)]
pub struct ReqwestHttpClient {
    client: reqwest::Client,
}

impl ReqwestHttpClient {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_client(client: reqwest::Client) -> Self {
        Self { client }
    }

    pub fn inner(&self) -> &reqwest::Client {
        &self.client
    }
}

impl HttpClient for ReqwestHttpClient {
    type Error = ReqwestClientError;

    async fn execute(&self, request: HttpRequest) -> Result<HttpResponse, Self::Error> {
        let method = match request.method {
            HttpMethod::Get => reqwest::Method::GET,
            HttpMethod::Post => reqwest::Method::POST,
            HttpMethod::Patch => reqwest::Method::PATCH,
            HttpMethod::Put => reqwest::Method::PUT,
            HttpMethod::Delete => reqwest::Method::DELETE,
        };

        let mut builder = self.client.request(method, &request.url);
        for (name, value) in request.headers {
            let header_name = HeaderName::from_bytes(name.as_bytes()).map_err(|source| {
                ReqwestClientError::InvalidHeaderName {
                    name: name.clone(),
                    source,
                }
            })?;
            let header_value = HeaderValue::from_str(&value)
                .map_err(|source| ReqwestClientError::InvalidHeaderValue { name, source })?;
            builder = builder.header(header_name, header_value);
        }

        if let Some(body) = request.body {
            builder = builder.body(body);
        }

        let response = builder.send().await?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(k, v)| {
                v.to_str()
                    .ok()
                    .map(|val| (k.as_str().to_owned(), val.to_owned()))
            })
            .collect();
        let body = response.bytes().await?.to_vec();

        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }
}
