//! Local management is confined to the service user's private directory.
//! Only the Unix listener receives the manager layer. TCP keeps normal authentication.
use super::{Gateway, Result};
use axum::{
    extract::Request,
    http::{HeaderValue, header},
    middleware::{self, Next},
};
use std::{
    fs::{self, File},
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt},
    path::Path,
};

pub fn private_profile(dir: &Path) -> Result<()> {
    if !dir.exists() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    let meta = dir.symlink_metadata()?;
    // SAFETY: geteuid has no parameters or preconditions.
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return Err("The service profile must be owned by this user with mode 0700".into());
    }
    Ok(())
}

pub fn exclusive(dir: &Path) -> Result<File> {
    let file = File::options()
        .create(true)
        .append(true)
        .open(dir.join("service.lock"))?;
    file.try_lock().map_err(|_| "Service profile in use")?;
    Ok(file)
}

pub fn allowed(path: &str) -> bool {
    (matches!(path, "/healthz" | "/readyz") || path.starts_with("/admin/"))
        && !path.contains("..")
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_-.".contains(&b))
}

pub fn serve(
    dir: &Path,
    gateway: &mut Gateway,
) -> Result<tokio::task::JoinHandle<std::io::Result<()>>> {
    let router = gateway
        .management
        .take()
        .ok_or("Management requires the native gateway")?;
    let socket = dir.join("control.sock");
    if let Ok(meta) = socket.symlink_metadata() {
        if !meta.file_type().is_socket() {
            return Err("Unexpected file at control socket path".into());
        }
        fs::remove_file(&socket)?;
    }
    let listener = tokio::net::UnixListener::bind(&socket)?;
    let mut auth = HeaderValue::from_str(&format!("Bearer {}", gateway.token))?;
    auth.set_sensitive(true);
    let local = router.layer(middleware::from_fn(move |mut req: Request, next: Next| {
        let auth = auth.clone();
        async move {
            if !allowed(req.uri().path()) {
                return axum::response::Response::builder()
                    .status(404)
                    .body(axum::body::Body::empty())
                    .unwrap();
            }
            req.headers_mut().insert(header::AUTHORIZATION, auth);
            next.run(req).await
        }
    }));
    Ok(tokio::spawn(
        async move { axum::serve(listener, local).await },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    #[test]
    fn management_requires_private_directory_and_exclusive_writer() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("profile");
        private_profile(&p).unwrap();
        let _lock = exclusive(&p).unwrap();
        assert!(exclusive(&p).is_err());
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(private_profile(&p).is_err());
        for path in ["/v1/models", "/admin/../v1", "//evil", "/admin/%2e%2e"] {
            assert!(!allowed(path));
        }
        assert!(allowed("/admin/mcp/servers/toggle"));
    }
}
