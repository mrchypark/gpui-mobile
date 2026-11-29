//! Background directory observation and periodic worker scheduling
//! (Android WorkManager/ContentObserver and iOS BGTaskScheduler/vnode observer).

use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::Arc;

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "ios")]
mod ios;

const MIN_INTERVAL_MINS: u32 = 15;

type TaskHandler = Arc<dyn Fn(&str) + Send + Sync + 'static>;

static TASK_HANDLER: Mutex<Option<TaskHandler>> = Mutex::new(None);
static PENDING_TASKS: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

fn validate_non_empty<'a>(value: &'a str, field: &str) -> Result<&'a str, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(format!("{field} must not be empty"));
    }
    Ok(trimmed)
}

fn validate_periodic_args(task_id: &str, interval_mins: u32) -> Result<&str, String> {
    let task_id = validate_non_empty(task_id, "task_id")?;
    if interval_mins < MIN_INTERVAL_MINS {
        return Err(format!(
            "interval_mins must be at least {MIN_INTERVAL_MINS} minutes"
        ));
    }
    Ok(task_id)
}

/// Register a Rust callback invoked when a background task or directory observer fires.
pub fn register_task_handler(handler: impl Fn(&str) + Send + Sync + 'static) {
    *TASK_HANDLER.lock() = Some(Arc::new(handler));
}

/// Drain pending `task_id` markers enqueued by background workers or observers.
pub fn take_pending_tasks() -> Vec<String> {
    PENDING_TASKS.lock().drain(..).collect()
}

/// Record a pending `task_id` marker (deduplicated) and invoke the registered handler if any.
pub fn dispatch_task_trigger(task_id: &str) {
    let Ok(task_id) = validate_non_empty(task_id, "task_id") else {
        return;
    };
    {
        let mut pending = PENDING_TASKS.lock();
        if !pending.iter().any(|existing| existing == task_id) {
            pending.push_back(task_id.to_owned());
        }
    }
    let handler = TASK_HANDLER.lock().clone();
    if let Some(handler) = handler {
        handler(task_id);
    }
}

/// Watch a user-selected directory (SAF tree URI on Android, path/`file://` URL on iOS)
/// and trigger `task_id` when contents change.
pub fn register_directory_observer(tree_uri: &str, task_id: &str) -> Result<(), String> {
    let tree_uri = validate_non_empty(tree_uri, "tree_uri")?;
    let task_id = validate_non_empty(task_id, "task_id")?;
    #[cfg(target_os = "ios")]
    {
        ios::register_directory_observer(tree_uri, task_id)
    }
    #[cfg(target_os = "android")]
    {
        android::register_directory_observer(tree_uri, task_id)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = (tree_uri, task_id);
        Err("background is only available on iOS and Android".into())
    }
}

/// Stop a previously registered directory observer for `task_id`.
pub fn unregister_directory_observer(task_id: &str) -> Result<(), String> {
    let task_id = validate_non_empty(task_id, "task_id")?;
    #[cfg(target_os = "ios")]
    {
        ios::unregister_directory_observer(task_id)
    }
    #[cfg(target_os = "android")]
    {
        android::unregister_directory_observer(task_id)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = task_id;
        Err("background is only available on iOS and Android".into())
    }
}

/// Schedule periodic background work (`WorkManager` on Android, `BGTaskScheduler` on iOS).
pub fn schedule_periodic_task(
    task_id: &str,
    interval_mins: u32,
    requires_network: bool,
) -> Result<(), String> {
    let task_id = validate_periodic_args(task_id, interval_mins)?;
    #[cfg(target_os = "ios")]
    {
        ios::schedule_periodic_task(task_id, interval_mins, requires_network)
    }
    #[cfg(target_os = "android")]
    {
        android::schedule_periodic_task(task_id, interval_mins, requires_network)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = (task_id, interval_mins, requires_network);
        Err("background is only available on iOS and Android".into())
    }
}

/// Cancel scheduled background work for `task_id`.
pub fn cancel_task(task_id: &str) -> Result<(), String> {
    let task_id = validate_non_empty(task_id, "task_id")?;
    #[cfg(target_os = "ios")]
    {
        ios::cancel_task(task_id)
    }
    #[cfg(target_os = "android")]
    {
        android::cancel_task(task_id)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = task_id;
        Err("background is only available on iOS and Android".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn validates_inputs_and_minimum_interval() {
        assert!(validate_non_empty("", "task_id").is_err());
        assert!(validate_non_empty("   ", "tree_uri").is_err());
        assert!(validate_periodic_args("sync", 14).is_err());
        assert_eq!(validate_periodic_args(" sync ", 15), Ok("sync"));
    }

    #[test]
    fn dispatch_deduplicates_pending_markers_and_invokes_handler() {
        let _ = take_pending_tasks();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        register_task_handler(move |task_id| {
            if task_id == "scan_recordings" {
                hits_clone.fetch_add(1, Ordering::Relaxed);
            }
        });

        dispatch_task_trigger("scan_recordings");
        dispatch_task_trigger("scan_recordings");

        assert_eq!(hits.load(Ordering::Relaxed), 2);
        assert_eq!(take_pending_tasks(), vec!["scan_recordings".to_string()]);
        assert!(take_pending_tasks().is_empty());
    }
}
