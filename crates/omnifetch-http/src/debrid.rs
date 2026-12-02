use omnifetch_core::OmniError;
use reqwest::Client;
use serde::Deserialize;

/// Supported Debrid providers for resolving hoster links into high-speed direct HTTPS URLs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebridProvider {
    RealDebrid,
    AllDebrid,
    Premiumize,
}

#[derive(Debug, Deserialize)]
struct RealDebridResp {
    download: Option<String>,
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AllDebridResp {
    status: String,
    data: Option<AllDebridData>,
}

#[derive(Debug, Deserialize)]
struct AllDebridData {
    link: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PremiumizeResp {
    status: String,
    location: Option<String>,
    message: Option<String>,
}

/// Unrestricts `link` using the configured Debrid provider and API key.
pub async fn unrestrict_debrid_link(
    client: &Client,
    provider: DebridProvider,
    api_key: &str,
    link: &str,
    base_url_override: Option<&str>,
) -> Result<String, OmniError> {
    if api_key.trim().is_empty() {
        return Err(OmniError::AuthRequired {
            reason: "Debrid API key is empty".into(),
        });
    }

    match provider {
        DebridProvider::RealDebrid => {
            let base = base_url_override
                .unwrap_or("https://api.real-debrid.com")
                .trim_end_matches('/');
            let resp = client
                .post(format!("{base}/rest/1.0/unrestrict/link"))
                .bearer_auth(api_key)
                .form(&[("link", link)])
                .send()
                .await
                .map_err(net_err)?;
            let parsed: RealDebridResp = resp.json().await.map_err(net_err)?;
            parsed.download.ok_or_else(|| OmniError::Network {
                message: parsed
                    .error
                    .unwrap_or_else(|| "Real-Debrid returned no download link".into()),
                retryable: false,
            })
        }
        DebridProvider::AllDebrid => {
            let base = base_url_override
                .unwrap_or("https://api.alldebrid.com")
                .trim_end_matches('/');
            let resp = client
                .get(format!("{base}/v4/link/unlock"))
                .query(&[("agent", "OmniFetch"), ("apikey", api_key), ("link", link)])
                .send()
                .await
                .map_err(net_err)?;
            let parsed: AllDebridResp = resp.json().await.map_err(net_err)?;
            if parsed.status != "success" {
                return Err(OmniError::Network {
                    message: "AllDebrid unlock failed".into(),
                    retryable: false,
                });
            }
            parsed
                .data
                .and_then(|d| d.link)
                .ok_or_else(|| OmniError::Network {
                    message: "AllDebrid returned no link".into(),
                    retryable: false,
                })
        }
        DebridProvider::Premiumize => {
            let base = base_url_override
                .unwrap_or("https://www.premiumize.me")
                .trim_end_matches('/');
            let resp = client
                .post(format!("{base}/api/transfer/directdl"))
                .form(&[("apikey", api_key), ("src", link)])
                .send()
                .await
                .map_err(net_err)?;
            let parsed: PremiumizeResp = resp.json().await.map_err(net_err)?;
            if parsed.status != "success" {
                return Err(OmniError::Network {
                    message: parsed
                        .message
                        .unwrap_or_else(|| "Premiumize directdl failed".into()),
                    retryable: false,
                });
            }
            parsed.location.ok_or_else(|| OmniError::Network {
                message: "Premiumize returned no location".into(),
                retryable: false,
            })
        }
    }
}

fn net_err(err: reqwest::Error) -> OmniError {
    OmniError::Network {
        message: err.to_string(),
        retryable: err.is_timeout() || err.is_connect(),
    }
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::routing::post;
    use reqwest::Client;

    use super::{DebridProvider, unrestrict_debrid_link};

    #[tokio::test]
    async fn unrestricts_real_debrid_link_against_mock_api() {
        let app = Router::new().route(
            "/rest/1.0/unrestrict/link",
            post(|| async { r#"{"download":"https://cdn.rd.test/direct.mkv"}"# }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve");
        });

        let resolved = unrestrict_debrid_link(
            &Client::new(),
            DebridProvider::RealDebrid,
            "test-token",
            "https://hoster.test/file",
            Some(&format!("http://{addr}")),
        )
        .await
        .expect("unrestrict");

        assert_eq!(resolved, "https://cdn.rd.test/direct.mkv");
    }
}
