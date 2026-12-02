use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use axum::body::Body;
use bytes::Bytes;
use futures_util::{stream::BoxStream, StreamExt};
use object_store::{
    aws::AmazonS3Builder, local::LocalFileSystem, memory::InMemory, path::Path as ObjectPath,
    ObjectStore, WriteMultipart,
};
use url::Url;

use crate::ApiError;

#[derive(Clone)]
pub struct Storage {
    store: Arc<dyn ObjectStore>,
    local_dir: Option<PathBuf>,
    backend_name: &'static str,
}

fn storage_err(err: impl std::fmt::Display) -> ApiError {
    ApiError::Internal(format!("storage: {err}"))
}

fn is_truthy(val: &str) -> bool {
    matches!(
        val.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

impl Storage {
    pub fn from_config(storage_url: Option<&str>, data_dir: &Path) -> Result<Self, String> {
        let Some(raw) = storage_url.map(str::trim).filter(|s| !s.is_empty()) else {
            return Self::from_local_dir(data_dir.to_path_buf());
        };

        let url = Url::parse(raw).map_err(|e| format!("invalid STORAGE_URL {raw:?}: {e}"))?;
        match url.scheme() {
            "file" => {
                let dir = url
                    .to_file_path()
                    .map_err(|()| format!("invalid file:// STORAGE_URL {raw:?}"))?;
                Self::from_local_dir(dir)
            }
            "s3" | "s3a" => {
                let mut builder = AmazonS3Builder::from_env().with_url(raw);
                let custom_endpoint = std::env::var("AWS_ENDPOINT_URL")
                    .ok()
                    .or_else(|| std::env::var("AWS_ENDPOINT").ok())
                    .or_else(|| std::env::var("S3_ENDPOINT_URL").ok())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());

                if let Some(ref endpoint) = custom_endpoint {
                    builder = builder.with_endpoint(endpoint);
                    if endpoint.starts_with("http://")
                        && std::env::var_os("AWS_ALLOW_HTTP").is_none()
                    {
                        builder = builder.with_allow_http(true);
                    }
                }
                if std::env::var("S3_ALLOW_HTTP")
                    .ok()
                    .is_some_and(|v| is_truthy(&v))
                {
                    builder = builder.with_allow_http(true);
                }

                let store = builder
                    .build()
                    .map_err(|e| format!("failed to configure S3 storage {raw:?}: {e}"))?;
                Ok(Self {
                    store: Arc::new(store),
                    local_dir: None,
                    backend_name: "s3",
                })
            }
            "memory" => Ok(Self::in_memory()),
            other => Err(format!(
                "unsupported STORAGE_URL scheme {other:?}; expected file://, s3://, or memory://"
            )),
        }
    }

    pub fn from_local_dir(dir: PathBuf) -> Result<Self, String> {
        for sub in ["inputs", "outputs"] {
            let path = dir.join(sub);
            std::fs::create_dir_all(&path)
                .map_err(|e| format!("cannot use {}: {e}", path.display()))?;
        }
        let store = LocalFileSystem::new_with_prefix(&dir)
            .map_err(|e| format!("cannot initialize local storage {}: {e}", dir.display()))?;
        Ok(Self {
            store: Arc::new(store),
            local_dir: Some(dir),
            backend_name: "local",
        })
    }

    pub fn in_memory() -> Self {
        Self {
            store: Arc::new(InMemory::new()),
            local_dir: None,
            backend_name: "memory",
        }
    }

    pub fn local_dir(&self) -> Option<&Path> {
        self.local_dir.as_deref()
    }

    pub fn backend_name(&self) -> &'static str {
        self.backend_name
    }

    fn parse_path(key: &str) -> Result<ObjectPath, ApiError> {
        ObjectPath::parse(key).map_err(|e| ApiError::BadRequest(format!("invalid key: {e}")))
    }

    /// Streams `body` into object storage under `key` with bounded memory and aborts on failure.
    pub async fn put_stream(&self, key: &str, body: Body, max_bytes: u64) -> Result<u64, ApiError> {
        let path = Self::parse_path(key)?;
        let mut stream = body.into_data_stream();
        let mut writer: Option<WriteMultipart> = None;
        let mut written: u64 = 0;

        while let Some(next) = stream.next().await {
            let chunk = match next {
                Ok(c) => c,
                Err(e) => {
                    if let Some(w) = writer.take() {
                        let _ = w.abort().await;
                    }
                    return Err(ApiError::BadRequest(format!("upload interrupted: {e}")));
                }
            };
            if chunk.is_empty() {
                continue;
            }
            written = written.saturating_add(chunk.len() as u64);
            if written > max_bytes {
                if let Some(w) = writer.take() {
                    let _ = w.abort().await;
                }
                return Err(ApiError::PayloadTooLarge(format!(
                    "upload exceeds {max_bytes} bytes"
                )));
            }
            if writer.is_none() {
                let upload = self.store.put_multipart(&path).await.map_err(storage_err)?;
                writer = Some(WriteMultipart::new(upload));
            }
            if let Some(ref mut w) = writer {
                if let Err(e) = w.wait_for_capacity(4).await {
                    if let Some(w) = writer.take() {
                        let _ = w.abort().await;
                    }
                    return Err(storage_err(e));
                }
                w.put(chunk);
            }
        }

        let Some(w) = writer else {
            return Err(ApiError::BadRequest("empty upload".into()));
        };
        w.finish().await.map_err(storage_err)?;
        Ok(written)
    }

    pub async fn exists(&self, key: &str) -> Result<bool, ApiError> {
        let path = Self::parse_path(key)?;
        match self.store.head(&path).await {
            Ok(_) => Ok(true),
            Err(object_store::Error::NotFound { .. }) => Ok(false),
            Err(e) => Err(storage_err(e)),
        }
    }

    pub async fn get_stream(
        &self,
        key: &str,
    ) -> Result<(u64, BoxStream<'static, Result<Bytes, std::io::Error>>), ApiError> {
        let path = Self::parse_path(key)?;
        let res = self.store.get(&path).await.map_err(|e| match e {
            object_store::Error::NotFound { .. } => ApiError::NotFound,
            other => storage_err(other),
        })?;
        let len = res.meta.size as u64;
        let stream = res
            .into_stream()
            .map(|res| res.map_err(std::io::Error::other))
            .boxed();
        Ok((len, stream))
    }

    pub async fn delete(&self, key: &str) -> bool {
        let Ok(path) = ObjectPath::parse(key) else {
            return false;
        };
        self.store.delete(&path).await.is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;

    #[tokio::test]
    async fn in_memory_storage_roundtrip_and_limits() {
        let store = Storage::in_memory();

        let err = store
            .put_stream("inputs/empty.wav", Body::empty(), 1024)
            .await
            .unwrap_err();
        assert!(matches!(err, ApiError::BadRequest(_)));

        let err = store
            .put_stream(
                "inputs/too-big.wav",
                Body::from(vec![b'a'; 17]),
                16,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, ApiError::PayloadTooLarge(_)));
        assert!(!store.exists("inputs/too-big.wav").await.unwrap());

        let n = store
            .put_stream("inputs/ok.wav", Body::from(b"hello world".to_vec()), 1024)
            .await
            .unwrap();
        assert_eq!(n, 11);
        assert!(store.exists("inputs/ok.wav").await.unwrap());

        let (len, mut stream) = store.get_stream("inputs/ok.wav").await.unwrap();
        assert_eq!(len, 11);
        let mut collected = Vec::new();
        while let Some(chunk) = stream.next().await {
            collected.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(collected, b"hello world");

        assert!(store.delete("inputs/ok.wav").await);
        assert!(!store.exists("inputs/ok.wav").await.unwrap());

        let missing = store.get_stream("inputs/ok.wav").await;
        assert!(matches!(missing, Err(ApiError::NotFound)));
        let _ = StatusCode::OK;
    }

    #[test]
    fn from_config_supports_file_memory_and_rejects_unknown_scheme() {
        let dir = std::env::temp_dir().join(format!("gpuq-storage-{}", uuid::Uuid::new_v4()));
        let s = Storage::from_config(None, &dir).unwrap();
        assert_eq!(s.backend_name(), "local");
        assert_eq!(s.local_dir(), Some(dir.as_path()));
        assert!(dir.join("inputs").is_dir());
        assert!(dir.join("outputs").is_dir());

        let mem = Storage::from_config(Some("memory://"), &dir).unwrap();
        assert_eq!(mem.backend_name(), "memory");
        assert!(mem.local_dir().is_none());

        let err = Storage::from_config(Some("ftp://example.com/bucket"), &dir)
            .err()
            .unwrap();
        assert!(err.contains("unsupported STORAGE_URL scheme"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
