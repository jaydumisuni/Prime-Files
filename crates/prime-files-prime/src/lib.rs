//! Typed Prime OS authority adapters.
//!
//! This crate intentionally does not recreate Prime Search, Prime Terminal,
//! Prime Exec, PHI, or Storage Intelligence. It binds Prime Files to the
//! contracts those systems actually expose and keeps absent authorities
//! explicitly unavailable.

use prime_contracts::{
    APPLICATIONS_PROJECTION_SCHEMA, ApplicationsProjection, CAPABILITY_INTERFACE,
    CAPABILITY_INTERFACE_VERSION, HardwareProjection, NativeLaunchEvidence,
    SHELL_LAUNCH_REQUEST_SCHEMA, ShellLaunchRequest, StoragePressureState, StorageProjection,
};
use thiserror::Error;

/// Prime Core route for storage truth.
pub const STORAGE_ROUTE: &str = "/v1/storage";
/// Prime Core route for hardware truth.
pub const HARDWARE_ROUTE: &str = "/v1/hardware";
/// Prime Core route for selected applications.
pub const APPLICATIONS_ROUTE: &str = "/v1/applications";
/// Prime Core route for admitted Shell launch.
pub const SHELL_LAUNCH_ROUTE: &str = "/v1/shell/launch";

/// Maximum JSON response accepted from Prime Core by the file manager.
pub const MAX_CORE_RESPONSE_BYTES: u64 = 2 * 1024 * 1024;

/// Native Prime Desktop transport over the frozen Core AF_UNIX endpoint.
///
/// Android does not use this filesystem socket transport; its platform layer
/// supplies the PrimeCoreTransport trait over the reserved LocalSocket inherited
/// from Android init.
#[cfg(all(unix, not(any(target_os = "android", target_os = "ios"))))]
#[derive(Debug, Clone)]
pub struct UnixCoreTransport {
    socket_path: std::path::PathBuf,
}

#[cfg(all(unix, not(any(target_os = "android", target_os = "ios"))))]
impl UnixCoreTransport {
    /// Bind the production Prime Core endpoint.
    pub fn production() -> Self {
        Self::new("/run/prime/core.sock")
    }

    /// Bind an explicit endpoint, primarily for qualified lab/runtime proof.
    pub fn new(path: impl Into<std::path::PathBuf>) -> Self {
        Self {
            socket_path: path.into(),
        }
    }

    fn request(&self, method: &str, route: &str, body: &[u8]) -> Result<Vec<u8>, TransportError> {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixStream;
        use std::time::Duration;

        if !route.starts_with("/v1/") || route.contains(['\r', '\n']) {
            return Err(TransportError {
                message: "refusing invalid Prime Core route".into(),
            });
        }
        if body.len() > 16 * 1024 {
            return Err(TransportError {
                message: "refusing Prime Core mutation body above 16 KiB".into(),
            });
        }

        let mut stream =
            UnixStream::connect(&self.socket_path).map_err(|error| TransportError {
                message: format!(
                    "could not connect to Prime Core at {}: {error}",
                    self.socket_path.display()
                ),
            })?;
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .map_err(io_transport)?;
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .map_err(io_transport)?;

        let mut request = format!(
            "{method} {route} HTTP/1.1\r\nHost: prime-core\r\nPrime-Interface-Accept: {CAPABILITY_INTERFACE_VERSION}\r\nConnection: close\r\n"
        );
        if method == "POST" {
            request.push_str("Content-Type: application/json\r\n");
        }
        request.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
        stream.write_all(request.as_bytes()).map_err(io_transport)?;
        stream.write_all(body).map_err(io_transport)?;
        stream.flush().map_err(io_transport)?;

        let mut response = Vec::new();
        stream
            .take(MAX_CORE_RESPONSE_BYTES + 1)
            .read_to_end(&mut response)
            .map_err(io_transport)?;
        if response.len() as u64 > MAX_CORE_RESPONSE_BYTES {
            return Err(TransportError {
                message: "Prime Core response exceeded 2 MiB bound".into(),
            });
        }
        parse_http_response(&response)
    }
}

#[cfg(all(unix, not(any(target_os = "android", target_os = "ios"))))]
impl PrimeCoreTransport for UnixCoreTransport {
    fn get(&self, route: &str) -> Result<Vec<u8>, TransportError> {
        self.request("GET", route, &[])
    }

    fn post(&self, route: &str, body: &[u8]) -> Result<Vec<u8>, TransportError> {
        self.request("POST", route, body)
    }
}

#[cfg(all(unix, not(any(target_os = "android", target_os = "ios"))))]
fn io_transport(error: std::io::Error) -> TransportError {
    TransportError {
        message: error.to_string(),
    }
}

#[cfg(all(unix, not(any(target_os = "android", target_os = "ios"))))]
fn parse_http_response(response: &[u8]) -> Result<Vec<u8>, TransportError> {
    let Some(split) = response.windows(4).position(|window| window == b"\r\n\r\n") else {
        return Err(TransportError {
            message: "Prime Core returned malformed HTTP headers".into(),
        });
    };
    let header_bytes = &response[..split];
    let body = response[split + 4..].to_vec();
    let headers = std::str::from_utf8(header_bytes).map_err(|_| TransportError {
        message: "Prime Core returned non-UTF-8 HTTP headers".into(),
    })?;
    let mut lines = headers.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| TransportError {
            message: "Prime Core returned malformed HTTP status".into(),
        })?;

    let mut version = None;
    let mut content_length = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("prime-interface-version") {
            version = Some(value.trim());
        } else if name.eq_ignore_ascii_case("content-length") {
            content_length = value.trim().parse::<usize>().ok();
        }
    }

    if let Some(length) = content_length {
        if length != body.len() {
            return Err(TransportError {
                message: format!(
                    "Prime Core Content-Length {length} disagrees with {} received bytes",
                    body.len()
                ),
            });
        }
    }
    if !(200..300).contains(&status) {
        let detail = String::from_utf8_lossy(&body);
        return Err(TransportError {
            message: format!("Prime Core HTTP {status}: {}", detail.trim()),
        });
    }
    if version != Some(CAPABILITY_INTERFACE_VERSION) {
        return Err(TransportError {
            message: format!(
                "Prime Core response version {:?} is not {}",
                version, CAPABILITY_INTERFACE_VERSION
            ),
        });
    }
    Ok(body)
}

/// A transport supplied by the platform integration layer.
///
/// The transport owns Unix socket / Android LocalSocket mechanics and Core
/// authorization. This crate owns contract parsing and cross-projection truth.
pub trait PrimeCoreTransport {
    /// Perform a version-negotiated read-only GET and return the JSON body.
    fn get(&self, route: &str) -> Result<Vec<u8>, TransportError>;
    /// Perform an authorized version-negotiated POST and return the JSON body.
    fn post(&self, route: &str, body: &[u8]) -> Result<Vec<u8>, TransportError>;
}

/// Transport failure without pretending the owning Prime subsystem succeeded.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("{message}")]
pub struct TransportError {
    /// Truthful transport or Core error.
    pub message: String,
}

/// Prime Files adapter failure.
#[derive(Debug, Error)]
pub enum AdapterError {
    /// Prime Core transport failed.
    #[error("Prime Core transport failed: {0}")]
    Transport(#[from] TransportError),
    /// Prime Core JSON did not match the frozen authoritative contract.
    #[error("Prime Core contract decode failed: {0}")]
    Decode(#[from] serde_json::Error),
    /// The projection violated interface or cross-projection identity truth.
    #[error("Prime Core projection rejected: {0}")]
    InvalidProjection(String),
}

/// An exact, internally consistent Prime Core snapshot used by Prime Files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreSnapshot {
    /// Authoritative storage projection.
    pub storage: StorageProjection,
    /// Authoritative hardware projection.
    pub hardware: HardwareProjection,
    /// Authoritative selected-application projection.
    pub applications: ApplicationsProjection,
}

/// Whether an external Prime authority is actually usable by this generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthorityAvailability {
    /// The authority is bound to an actual implemented route/contract.
    Bound,
    /// The authority does not exist or has no qualified integration route yet.
    Unavailable(&'static str),
}

/// Current integration truth, not a feature wish list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorityStatus {
    /// Prime Storage/Core projection.
    pub storage: AuthorityAvailability,
    /// Prime Hardware Graph projection. PHI remains separate until implemented.
    pub hardware_graph: AuthorityAvailability,
    /// Prime Exec application routing through the Shell launch contract.
    pub exec_application_launch: AuthorityAvailability,
    /// Prime Search system-wide authority.
    pub system_search: AuthorityAvailability,
    /// Prime Terminal execution authority.
    pub terminal: AuthorityAvailability,
    /// PHI resource-policy authority.
    pub phi: AuthorityAvailability,
    /// Arbitrary file open-with routing.
    pub open_with: AuthorityAvailability,
}

/// Return the integration truth supported by the currently recovered Prime generation.
pub fn authority_status() -> AuthorityStatus {
    AuthorityStatus {
        storage: AuthorityAvailability::Bound,
        hardware_graph: AuthorityAvailability::Bound,
        exec_application_launch: AuthorityAvailability::Bound,
        system_search: AuthorityAvailability::Unavailable(
            "Prime Search has no owning runtime/repository yet; use bounded Prime Files local search",
        ),
        terminal: AuthorityAvailability::Unavailable(
            "Prime Terminal is roadmap-only and has no qualified runtime/API yet",
        ),
        phi: AuthorityAvailability::Unavailable(
            "PHI is an additive proposal and has no qualified resource-policy runtime yet",
        ),
        open_with: AuthorityAvailability::Unavailable(
            "Prime Core exposes application listing/launch but no arbitrary file open-with contract yet",
        ),
    }
}

/// Conservative background-work decision derived only from authoritative storage pressure.
///
/// This is deliberately not called PHI. Memory/thermal/battery scheduling remains
/// unavailable until PHI exposes a qualified runtime contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageWorkBudget {
    /// Whether expensive indexing should start.
    pub allow_indexing: bool,
    /// Whether non-essential preview generation should start.
    pub allow_nonessential_previews: bool,
    /// Mechanical reason.
    pub reason: &'static str,
}

/// Convert Prime Storage pressure into a bounded Prime Files storage budget.
pub fn storage_work_budget(storage: &StorageProjection) -> StorageWorkBudget {
    match storage.inventory.pressure.state {
        StoragePressureState::Normal => StorageWorkBudget {
            allow_indexing: true,
            allow_nonessential_previews: true,
            reason: "Prime Storage reports NORMAL pressure",
        },
        StoragePressureState::Low => StorageWorkBudget {
            allow_indexing: false,
            allow_nonessential_previews: false,
            reason: "Prime Storage reports LOW pressure",
        },
        StoragePressureState::Critical => StorageWorkBudget {
            allow_indexing: false,
            allow_nonessential_previews: false,
            reason: "Prime Storage reports CRITICAL pressure",
        },
        StoragePressureState::Unknown => StorageWorkBudget {
            allow_indexing: false,
            allow_nonessential_previews: false,
            reason: "Prime Storage pressure is UNKNOWN",
        },
    }
}

/// Typed Prime Core client over a platform-owned transport.
pub struct PrimeCoreClient<T> {
    transport: T,
}

impl<T: PrimeCoreTransport> PrimeCoreClient<T> {
    /// Bind a transport.
    pub fn new(transport: T) -> Self {
        Self { transport }
    }

    /// Fetch storage, hardware and application truth and reject mixed generations/hosts.
    pub fn snapshot(&self) -> Result<CoreSnapshot, AdapterError> {
        let storage: StorageProjection = self.get_json(STORAGE_ROUTE)?;
        let hardware: HardwareProjection = self.get_json(HARDWARE_ROUTE)?;
        let applications: ApplicationsProjection = self.get_json(APPLICATIONS_ROUTE)?;

        validate_projection(&storage.interface, &storage.interface_version, "storage")?;
        validate_projection(&hardware.interface, &hardware.interface_version, "hardware")?;
        validate_projection(
            &applications.interface,
            &applications.interface_version,
            "applications",
        )?;
        if applications.schema != APPLICATIONS_PROJECTION_SCHEMA {
            return Err(AdapterError::InvalidProjection(format!(
                "applications schema {} is not {}",
                applications.schema, APPLICATIONS_PROJECTION_SCHEMA
            )));
        }

        if storage.host_id != hardware.host_id || storage.host_id != applications.host_id {
            return Err(AdapterError::InvalidProjection(
                "storage/hardware/applications host IDs disagree".into(),
            ));
        }
        if storage.generation_id != hardware.generation_id
            || storage.generation_id != applications.generation_id
        {
            return Err(AdapterError::InvalidProjection(
                "storage/hardware/applications generation IDs disagree".into(),
            ));
        }

        Ok(CoreSnapshot {
            storage,
            hardware,
            applications,
        })
    }

    /// Request launch of a selected, admitted Prime application.
    ///
    /// This never launches a raw path and never bypasses Prime Shell/Core admission.
    pub fn launch_selected(
        &self,
        application_id: uuid::Uuid,
    ) -> Result<NativeLaunchEvidence, AdapterError> {
        let request = ShellLaunchRequest {
            schema: SHELL_LAUNCH_REQUEST_SCHEMA.to_owned(),
            application_id,
        };
        let body = serde_json::to_vec(&request)?;
        let response = self.transport.post(SHELL_LAUNCH_ROUTE, &body)?;
        Ok(serde_json::from_slice(&response)?)
    }

    fn get_json<V: serde::de::DeserializeOwned>(&self, route: &str) -> Result<V, AdapterError> {
        Ok(serde_json::from_slice(&self.transport.get(route)?)?)
    }
}

fn validate_projection(interface: &str, version: &str, name: &str) -> Result<(), AdapterError> {
    if interface != CAPABILITY_INTERFACE {
        return Err(AdapterError::InvalidProjection(format!(
            "{name} interface {interface} is not {CAPABILITY_INTERFACE}"
        )));
    }
    if version != CAPABILITY_INTERFACE_VERSION {
        return Err(AdapterError::InvalidProjection(format!(
            "{name} interface version {version} is not {CAPABILITY_INTERFACE_VERSION}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use prime_contracts::{
        ApplicationEntry, CompatibilityRecord, ExecutionBackend, FingerprintConfidence,
        HardwareFingerprint, HardwareGraph, HardwareInventory, MechanicalCompatibilityState,
        StorageGenerationAccounting, StorageInventory, StoragePressure, StorageReserveVisibility,
        StorageTotals, VersionsProjection,
    };
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakeTransport {
        get: BTreeMap<String, Vec<u8>>,
        posted: Mutex<Vec<(String, Vec<u8>)>>,
        post_reply: Vec<u8>,
    }

    impl PrimeCoreTransport for FakeTransport {
        fn get(&self, route: &str) -> Result<Vec<u8>, TransportError> {
            self.get.get(route).cloned().ok_or_else(|| TransportError {
                message: format!("missing fake route {route}"),
            })
        }

        fn post(&self, route: &str, body: &[u8]) -> Result<Vec<u8>, TransportError> {
            self.posted
                .lock()
                .unwrap()
                .push((route.to_owned(), body.to_vec()));
            Ok(self.post_reply.clone())
        }
    }

    fn fixtures(
        generation: &str,
    ) -> (
        StorageProjection,
        HardwareProjection,
        ApplicationsProjection,
    ) {
        let host_id = uuid::Uuid::nil();
        let storage = StorageProjection {
            interface: CAPABILITY_INTERFACE.into(),
            interface_version: CAPABILITY_INTERFACE_VERSION.into(),
            host_id,
            generation_id: generation.into(),
            inventory: StorageInventory {
                schema: prime_contracts::STORAGE_INVENTORY_SCHEMA.into(),
                observed_at: "2026-12-20T00:00:00Z".into(),
                mount_namespace_source: "/proc/self/mountinfo".into(),
                mounts: Vec::new(),
                local_physical_totals: StorageTotals::default(),
                root_mount_id: None,
                generation_accounting: StorageGenerationAccounting {
                    current_generation_id: generation.into(),
                    current_generation_bytes: None,
                    previous_known_good_bytes: None,
                    recovery_generation_bytes: None,
                    staged_generation_bytes: None,
                    limitations: Vec::new(),
                },
                reserve: StorageReserveVisibility {
                    policy_configured: false,
                    protected_rollback_recovery_bytes: None,
                    limitations: Vec::new(),
                },
                pressure: StoragePressure {
                    state: StoragePressureState::Normal,
                    available_bytes: Some(1),
                    low_threshold_bytes: None,
                    critical_threshold_bytes: None,
                    limitations: Vec::new(),
                },
                limitations: Vec::new(),
            },
        };
        let hardware = HardwareProjection {
            interface: CAPABILITY_INTERFACE.into(),
            interface_version: CAPABILITY_INTERFACE_VERSION.into(),
            host_id,
            generation_id: generation.into(),
            graph: HardwareGraph {
                schema: prime_contracts::HARDWARE_GRAPH_SCHEMA.into(),
                revision: 1,
                topology_digest: "sha256:test".into(),
                observed_at: "2026-12-20T00:00:00Z".into(),
                inventory: HardwareInventory::default(),
                limitations: Vec::new(),
            },
        };
        let applications = ApplicationsProjection {
            schema: APPLICATIONS_PROJECTION_SCHEMA.into(),
            interface: CAPABILITY_INTERFACE.into(),
            interface_version: CAPABILITY_INTERFACE_VERSION.into(),
            host_id,
            generation_id: generation.into(),
            applications: Vec::<ApplicationEntry>::new(),
            limitations: Vec::new(),
        };
        (storage, hardware, applications)
    }

    fn transport(generation: &str) -> FakeTransport {
        let (storage, hardware, applications) = fixtures(generation);
        FakeTransport {
            get: [
                (STORAGE_ROUTE.into(), serde_json::to_vec(&storage).unwrap()),
                (
                    HARDWARE_ROUTE.into(),
                    serde_json::to_vec(&hardware).unwrap(),
                ),
                (
                    APPLICATIONS_ROUTE.into(),
                    serde_json::to_vec(&applications).unwrap(),
                ),
            ]
            .into_iter()
            .collect(),
            posted: Mutex::new(Vec::new()),
            post_reply: Vec::new(),
        }
    }

    #[test]
    fn snapshot_accepts_one_host_one_generation() {
        let client = PrimeCoreClient::new(transport("g1"));
        let snapshot = client.snapshot().unwrap();
        assert_eq!(snapshot.storage.generation_id, "g1");
    }

    #[test]
    fn snapshot_rejects_mixed_generation() {
        let mut fake = transport("g1");
        let (_, hardware, _) = fixtures("g2");
        fake.get.insert(
            HARDWARE_ROUTE.into(),
            serde_json::to_vec(&hardware).unwrap(),
        );
        let error = PrimeCoreClient::new(fake).snapshot().unwrap_err();
        assert!(error.to_string().contains("generation IDs disagree"));
    }

    #[test]
    fn storage_pressure_fails_closed_for_background_work() {
        let (mut storage, _, _) = fixtures("g1");
        storage.inventory.pressure.state = StoragePressureState::Unknown;
        let budget = storage_work_budget(&storage);
        assert!(!budget.allow_indexing);
        assert!(!budget.allow_nonessential_previews);

        storage.inventory.pressure.state = StoragePressureState::Critical;
        assert!(!storage_work_budget(&storage).allow_indexing);

        storage.inventory.pressure.state = StoragePressureState::Normal;
        assert!(storage_work_budget(&storage).allow_indexing);
    }

    #[test]
    fn absent_authorities_are_not_claimed() {
        let status = authority_status();
        assert_eq!(status.storage, AuthorityAvailability::Bound);
        assert_eq!(status.hardware_graph, AuthorityAvailability::Bound);
        assert!(matches!(
            status.system_search,
            AuthorityAvailability::Unavailable(_)
        ));
        assert!(matches!(
            status.terminal,
            AuthorityAvailability::Unavailable(_)
        ));
        assert!(matches!(status.phi, AuthorityAvailability::Unavailable(_)));
        assert!(matches!(
            status.open_with,
            AuthorityAvailability::Unavailable(_)
        ));
    }

    #[test]
    fn exact_prime_contract_dependency_exposes_v1() {
        let versions = VersionsProjection {
            interface: CAPABILITY_INTERFACE.into(),
            supported_versions: vec![CAPABILITY_INTERFACE_VERSION.into()],
        };
        assert_eq!(versions.interface, "prime.capability.v1");
        assert_eq!(versions.supported_versions, ["1.0"]);
    }

    #[cfg(all(unix, not(any(target_os = "android", target_os = "ios"))))]
    #[test]
    fn unix_transport_sends_version_and_requires_versioned_success() {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixListener;
        use std::thread;

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "prime-files-core-test-{}-{nonce}.sock",
            std::process::id()
        ));
        let listener = UnixListener::bind(&path).unwrap();
        let worker = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 2048];
            let read = stream.read(&mut request).unwrap();
            let request = String::from_utf8_lossy(&request[..read]);
            assert!(request.starts_with("GET /v1/storage HTTP/1.1\r\n"));
            assert!(request.contains("Prime-Interface-Accept: 1.0\r\n"));
            let body = br#"{"ok":true}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nPrime-Interface-Version: 1.0\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
        });

        let transport = UnixCoreTransport::new(&path);
        let body = transport.get(STORAGE_ROUTE).unwrap();
        assert_eq!(body, br#"{"ok":true}"#);
        worker.join().unwrap();
        let _ = std::fs::remove_file(path);
    }

    #[cfg(all(unix, not(any(target_os = "android", target_os = "ios"))))]
    #[test]
    fn successful_response_without_prime_version_is_rejected() {
        let response = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
        let error = parse_http_response(response).unwrap_err();
        assert!(error.to_string().contains("response version"));
    }

    #[test]
    fn compatibility_record_import_is_the_authoritative_type() {
        let record = CompatibilityRecord {
            state: MechanicalCompatibilityState::Functional,
            evidence_refs: vec!["proof".into()],
        };
        assert_eq!(record.evidence_refs, ["proof"]);
        let _ = ExecutionBackend::Native;
        let _ = FingerprintConfidence::Unprobed;
        let _ = HardwareFingerprint {
            algorithm: "sha256".into(),
            digest: None,
            confidence: FingerprintConfidence::Unprobed,
            observed_at: None,
        };
    }
}
