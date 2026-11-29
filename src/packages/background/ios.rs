use block2::RcBlock;
use objc2::runtime::{AnyObject, Bool};
use objc2::{class, msg_send};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::ffi::{c_void, CStr, CString};

#[link(name = "BackgroundTasks", kind = "framework")]
extern "C" {}

const O_EVTONLY: i32 = 0x8000;
const DISPATCH_VNODE_WRITE: usize = 0x2;

unsafe extern "C" {
    fn open(path: *const i8, oflag: i32, ...) -> i32;
    fn close(fd: i32) -> i32;
    static _dispatch_source_type_vnode: c_void;
    fn dispatch_source_create(
        source_type: *const c_void,
        handle: usize,
        mask: usize,
        queue: *mut c_void,
    ) -> *mut c_void;
    fn dispatch_source_set_event_handler_f(
        source: *mut c_void,
        handler: Option<unsafe extern "C" fn(*mut c_void)>,
    );
    fn dispatch_source_set_cancel_handler_f(
        source: *mut c_void,
        handler: Option<unsafe extern "C" fn(*mut c_void)>,
    );
    fn dispatch_set_context(object: *mut c_void, context: *mut c_void);
    fn dispatch_resume(object: *mut c_void);
    fn dispatch_source_cancel(source: *mut c_void);
    fn dispatch_release(object: *mut c_void);
}

struct VnodeObserver {
    source: *mut c_void,
}

unsafe impl Send for VnodeObserver {}

struct ObserverContext {
    fd: i32,
    task_id: String,
}

static OBSERVERS: Mutex<Option<HashMap<String, VnodeObserver>>> = Mutex::new(None);
static REGISTERED_BG_TASKS: Mutex<Option<HashSet<String>>> = Mutex::new(None);

unsafe extern "C" fn vnode_event_handler(context: *mut c_void) {
    if context.is_null() {
        return;
    }
    let ctx = &*(context as *const ObserverContext);
    super::dispatch_task_trigger(&ctx.task_id);
}

unsafe extern "C" fn vnode_cancel_handler(context: *mut c_void) {
    if context.is_null() {
        return;
    }
    let ctx = Box::from_raw(context as *mut ObserverContext);
    close(ctx.fd);
}

fn normalize_local_path(tree_uri: &str) -> Result<String, String> {
    let stripped = tree_uri.strip_prefix("file://").unwrap_or(tree_uri);
    if stripped.is_empty() {
        return Err("Directory path must not be empty".into());
    }
    Ok(stripped.to_owned())
}

pub fn register_directory_observer(tree_uri: &str, task_id: &str) -> Result<(), String> {
    let path = normalize_local_path(tree_uri)?;
    let c_path = CString::new(path.as_str()).map_err(|_| "Invalid NUL byte in path".to_string())?;
    let _ = unregister_directory_observer(task_id);

    unsafe {
        let fd = open(c_path.as_ptr(), O_EVTONLY);
        if fd < 0 {
            return Err(format!("Failed to open directory for observation: {path}"));
        }
        let source = dispatch_source_create(
            &_dispatch_source_type_vnode,
            fd as usize,
            DISPATCH_VNODE_WRITE,
            crate::ios::dispatch_get_main_queue(),
        );
        if source.is_null() {
            close(fd);
            return Err("dispatch_source_create failed for directory observer".into());
        }
        let ctx = Box::into_raw(Box::new(ObserverContext {
            fd,
            task_id: task_id.to_owned(),
        }));
        dispatch_set_context(source, ctx.cast());
        dispatch_source_set_event_handler_f(source, Some(vnode_event_handler));
        dispatch_source_set_cancel_handler_f(source, Some(vnode_cancel_handler));
        dispatch_resume(source);

        let mut guard = OBSERVERS.lock();
        let map = guard.get_or_insert_with(HashMap::new);
        map.insert(task_id.to_owned(), VnodeObserver { source });
    }
    Ok(())
}

pub fn unregister_directory_observer(task_id: &str) -> Result<(), String> {
    let removed = OBSERVERS
        .lock()
        .as_mut()
        .and_then(|map| map.remove(task_id));
    if let Some(observer) = removed {
        unsafe {
            dispatch_source_cancel(observer.source);
            dispatch_release(observer.source);
        }
    }
    Ok(())
}

unsafe fn nsstring_to_string(ns: *mut AnyObject) -> String {
    if ns.is_null() {
        return String::new();
    }
    let utf8: *const i8 = msg_send![ns, UTF8String];
    if utf8.is_null() {
        return String::new();
    }
    CStr::from_ptr(utf8).to_string_lossy().into_owned()
}

pub fn schedule_periodic_task(
    task_id: &str,
    interval_mins: u32,
    requires_network: bool,
) -> Result<(), String> {
    unsafe {
        let scheduler: *mut AnyObject = msg_send![class!(BGTaskScheduler), sharedScheduler];
        if scheduler.is_null() {
            return Err("BGTaskScheduler is unavailable".into());
        }
        let ns_id = crate::ios::util::nsstring(task_id);

        {
            let mut registered = REGISTERED_BG_TASKS.lock();
            let set = registered.get_or_insert_with(HashSet::new);
            if !set.contains(task_id) {
                let id_for_handler = task_id.to_owned();
                let handler = RcBlock::new(move |task: *mut AnyObject| {
                    super::dispatch_task_trigger(&id_for_handler);
                    if !task.is_null() {
                        let _: () = msg_send![task, setTaskCompletedWithSuccess: Bool::YES];
                    }
                });
                let ok: Bool = msg_send![
                    scheduler,
                    registerForTaskWithIdentifier: ns_id,
                    usingQueue: std::ptr::null::<AnyObject>(),
                    launchHandler: &*handler
                ];
                if ok.as_bool() {
                    set.insert(task_id.to_owned());
                }
            }
        }

        let request: *mut AnyObject = if requires_network {
            let req: *mut AnyObject = msg_send![class!(BGProcessingTaskRequest), alloc];
            let req: *mut AnyObject = msg_send![req, initWithIdentifier: ns_id];
            if !req.is_null() {
                let _: () = msg_send![req, setRequiresNetworkConnectivity: Bool::YES];
            }
            req
        } else {
            let req: *mut AnyObject = msg_send![class!(BGAppRefreshTaskRequest), alloc];
            msg_send![req, initWithIdentifier: ns_id]
        };
        if request.is_null() {
            return Err("Failed to allocate BGTaskRequest".into());
        }

        let delay_secs = f64::from(interval_mins) * 60.0;
        let begin_date: *mut AnyObject =
            msg_send![class!(NSDate), dateWithTimeIntervalSinceNow: delay_secs];
        let _: () = msg_send![request, setEarliestBeginDate: begin_date];

        let mut error: *mut AnyObject = std::ptr::null_mut();
        let submitted: Bool = msg_send![
            scheduler,
            submitTaskRequest: request,
            error: &mut error
        ];
        let _: () = msg_send![request, release];

        if !submitted.as_bool() {
            let msg = if !error.is_null() {
                let desc: *mut AnyObject = msg_send![error, localizedDescription];
                nsstring_to_string(desc)
            } else {
                "BGTaskScheduler.submitTaskRequest failed".into()
            };
            return Err(msg);
        }
        Ok(())
    }
}

pub fn cancel_task(task_id: &str) -> Result<(), String> {
    unsafe {
        let scheduler: *mut AnyObject = msg_send![class!(BGTaskScheduler), sharedScheduler];
        if scheduler.is_null() {
            return Err("BGTaskScheduler is unavailable".into());
        }
        let ns_id = crate::ios::util::nsstring(task_id);
        let _: () = msg_send![scheduler, cancelTaskRequestWithIdentifier: ns_id];
    }
    Ok(())
}
