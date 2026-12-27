use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;
use tokio::sync::mpsc::UnboundedSender;

static NEXT_CUSTOMER_CONNECTION_ID: AtomicU64 = AtomicU64::new(1);
static CUSTOMER_CONNECTIONS: LazyLock<
    Mutex<HashMap<String, HashMap<u64, UnboundedSender<serde_json::Value>>>>,
> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Registers one browser WebSocket for a customer session.
/// Multiple tabs may be connected to the same session simultaneously.
pub fn register_customer_connection(
    session_id: &str,
    sender: UnboundedSender<serde_json::Value>,
) -> (u64, bool) {
    let connection_id = NEXT_CUSTOMER_CONNECTION_ID.fetch_add(1, Ordering::Relaxed);
    let mut connections = CUSTOMER_CONNECTIONS.lock().unwrap();
    let session_connections = connections.entry(session_id.to_string()).or_default();
    let first_connection = session_connections.is_empty();
    session_connections.insert(connection_id, sender);
    (connection_id, first_connection)
}

/// Removes only the specified browser connection.
pub fn unregister_customer_connection(session_id: &str, connection_id: u64) -> bool {
    let mut connections = CUSTOMER_CONNECTIONS.lock().unwrap();
    if let Some(session_connections) = connections.get_mut(session_id) {
        session_connections.remove(&connection_id);
        if session_connections.is_empty() {
            connections.remove(session_id);
            return true;
        }
    }
    false
}

/// Returns whether a customer explicitly opened the coin-insertion flow
/// and its authenticated WebSocket is still connected for this session.
pub fn is_customer_session_connected(session_id: &str) -> bool {
    CUSTOMER_CONNECTIONS
        .lock()
        .unwrap()
        .get(session_id)
        .is_some_and(|session_connections| !session_connections.is_empty())
}

/// Sends a payment/session event to every connected tab for this session.
pub fn notify_customer_session(session_id: &str, message: serde_json::Value) {
    let mut connections = CUSTOMER_CONNECTIONS.lock().unwrap();
    if let Some(session_connections) = connections.get_mut(session_id) {
        session_connections.retain(|_, sender| sender.send(message.clone()).is_ok());
        if session_connections.is_empty() {
            connections.remove(session_id);
        }
    }
}

// Multi-vendo device connection tracking.

#[derive(Clone, Debug)]
pub struct VendoConnection {
    pub generation: u64,
    pub connected_at: Instant,
}

static VENDO_CONNECTIONS: LazyLock<Mutex<HashMap<String, VendoConnection>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

static NEXT_VENDO_CONNECTION_GENERATION: AtomicU64 = AtomicU64::new(1);

/// Registers a new authenticated device connection and returns its generation.
/// Authorizes a connection while holding the same lock used by credential
/// rotation/revocation, then registers it before releasing that lock.
/// This prevents a handshake using a stale verifier from registering after
/// an administrator has rotated or revoked the credential.
pub fn register_vendo_connection_with<T, E>(
    vendo_id: &str,
    authorize: impl FnOnce() -> Result<T, E>,
) -> Result<(u64, T), E> {
    let mut connections = VENDO_CONNECTIONS.lock().unwrap();
    let authorized = authorize()?;
    let generation = NEXT_VENDO_CONNECTION_GENERATION.fetch_add(1, Ordering::Relaxed);

    connections.insert(
        vendo_id.to_string(),
        VendoConnection {
            generation,
            connected_at: Instant::now(),
        },
    );

    Ok((generation, authorized))
}

/// Registers a connection directly. Production authentication should use
/// register_vendo_connection_with so credential mutations are serialized.
pub fn register_vendo_connection(vendo_id: &str) -> u64 {
    register_vendo_connection_with(vendo_id, || Ok::<(), ()>(()))
        .expect("unconditional vendo registration cannot fail")
        .0
}

/// Returns true only if this generation is still the current connection.
pub fn is_current_vendo_connection(vendo_id: &str, generation: u64) -> bool {
    VENDO_CONNECTIONS
        .lock()
        .unwrap()
        .get(vendo_id)
        .is_some_and(|connection| connection.generation == generation)
}

/// Runs a payment operation only while this authenticated connection remains
/// the current generation. Reconnect registration waits until the operation
/// finishes, so an old socket cannot race a replacement during payment credit.
pub fn with_current_vendo_connection<T>(
    vendo_id: &str,
    generation: u64,
    operation: impl FnOnce() -> T,
) -> Option<T> {
    let connections = VENDO_CONNECTIONS.lock().unwrap();

    if !connections
        .get(vendo_id)
        .is_some_and(|connection| connection.generation == generation)
    {
        return None;
    }

    Some(operation())
}

/// Removes a device only when the supplied generation is still current.
pub fn unregister_vendo_connection(vendo_id: &str, generation: u64) -> bool {
    let mut connections = VENDO_CONNECTIONS.lock().unwrap();

    if connections
        .get(vendo_id)
        .is_some_and(|connection| connection.generation == generation)
    {
        connections.remove(vendo_id);
        return true;
    }

    false
}

/// Checks whether a vendo currently has an authenticated WebSocket connection.
pub fn is_vendo_online(vendo_id: &str) -> bool {
    VENDO_CONNECTIONS.lock().unwrap().contains_key(vendo_id)
}

// Invalidates the current authenticated connection. The handler's generation
// check rejects subsequent messages from the old socket.
pub fn invalidate_vendo_connection(vendo_id: &str) -> bool {
    VENDO_CONNECTIONS.lock().unwrap().remove(vendo_id).is_some()
}

/// Runs an administrative credential or registration mutation while excluding
/// payment commits and reconnects. The live connection is invalidated only
/// after the persistent mutation succeeds.
pub fn mutate_vendo_connection<T, E>(
    vendo_id: &str,
    operation: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    let mut connections = VENDO_CONNECTIONS.lock().unwrap();
    let result = operation()?;
    connections.remove(vendo_id);
    Ok(result)
}
// Runs an operation while the vendo's authenticated connection remains locked.
pub fn with_vendo_online<T>(vendo_id: &str, operation: impl FnOnce() -> T) -> Option<T> {
    let connections = VENDO_CONNECTIONS.lock().unwrap();

    if !connections.contains_key(vendo_id) {
        return None;
    }

    Some(operation())
}

/// Returns a snapshot of currently connected vendo IDs.
pub fn list_online_vendo_ids() -> Vec<String> {
    VENDO_CONNECTIONS.lock().unwrap().keys().cloned().collect()
}

#[cfg(test)]
mod vendo_connection_tests {
    use super::*;

    #[test]
    fn connection_registration_requires_successful_authorization() {
        static NEXT_TEST_ID: AtomicU64 = AtomicU64::new(1);
        let test_id = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
        let vendo_id = format!("test-vendo-auth-gate-{test_id}");

        let rejected: Result<(u64, ()), &str> =
            register_vendo_connection_with(&vendo_id, || Err("credential revoked"));
        assert_eq!(rejected, Err("credential revoked"));
        assert!(!is_vendo_online(&vendo_id));

        let (generation, value) =
            register_vendo_connection_with(&vendo_id, || Ok::<_, &str>(42)).unwrap();
        assert_eq!(value, 42);
        assert!(is_vendo_online(&vendo_id));
        assert!(is_current_vendo_connection(&vendo_id, generation));
        assert!(unregister_vendo_connection(&vendo_id, generation));
    }

    #[test]
    fn reconnect_replaces_old_generation_safely() {
        static NEXT_TEST_ID: AtomicU64 = AtomicU64::new(1);
        let test_id = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
        let vendo_id = format!("test-vendo-{test_id}");

        let first = register_vendo_connection(&vendo_id);
        assert!(is_vendo_online(&vendo_id));
        assert!(is_current_vendo_connection(&vendo_id, first));

        let second = register_vendo_connection(&vendo_id);
        assert_ne!(first, second);
        assert!(!is_current_vendo_connection(&vendo_id, first));
        assert!(is_current_vendo_connection(&vendo_id, second));

        // A stale socket must not enter the payment critical section, while
        // the replacement connection is allowed to do so.
        assert_eq!(with_current_vendo_connection(&vendo_id, first, || 42), None);
        assert_eq!(
            with_current_vendo_connection(&vendo_id, second, || 42),
            Some(42)
        );

        assert!(!unregister_vendo_connection(&vendo_id, first));
        assert!(is_vendo_online(&vendo_id));
        assert!(is_current_vendo_connection(&vendo_id, second));

        assert!(unregister_vendo_connection(&vendo_id, second));
        assert!(!is_vendo_online(&vendo_id));
    }

    #[test]
    fn admin_delete_invalidates_connection_only_after_success() {
        static NEXT_TEST_ID: AtomicU64 = AtomicU64::new(1);
        let test_id = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
        let vendo_id = format!("test-vendo-delete-{test_id}");

        register_vendo_connection(&vendo_id);

        let failed: Result<(), &str> =
            mutate_vendo_connection(&vendo_id, || Err("simulated database failure"));
        assert_eq!(failed, Err("simulated database failure"));
        assert!(is_vendo_online(&vendo_id));

        let deleted = mutate_vendo_connection(&vendo_id, || Ok::<(), &str>(()));
        assert_eq!(deleted, Ok(()));
        assert!(!is_vendo_online(&vendo_id));
    }
}

#[cfg(test)]
mod customer_connection_tests {
    use super::{
        NEXT_CUSTOMER_CONNECTION_ID, is_customer_session_connected, register_customer_connection,
        unregister_customer_connection,
    };
    use std::sync::atomic::Ordering;

    #[test]
    fn coin_acceptor_authorization_requires_a_live_customer_connection() {
        let session_id = format!(
            "test-customer-coin-flow-{}",
            NEXT_CUSTOMER_CONNECTION_ID.load(Ordering::Relaxed)
        );
        assert!(!is_customer_session_connected(&session_id));

        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let (connection_id, first) = register_customer_connection(&session_id, sender);
        assert!(first);
        assert!(is_customer_session_connected(&session_id));

        assert!(unregister_customer_connection(&session_id, connection_id));
        assert!(!is_customer_session_connected(&session_id));
    }
}
