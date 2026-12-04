//! The virtual camera's extension, inside Lightair.app (`Contents/Library/SystemExtensions`, put
//! there by `cargo xtask bundle` and `dist`): Lightair asks macOS to activate it when the camera
//! is turned on and isn't there, and to deactivate it from the camera's menu (SystemExtensions
//! framework). macOS asks the user to allow it once, in System Settings, and activates
//! extensions only of apps in /Applications.

use std::sync::Mutex;

use dispatch2::{DispatchQoS, DispatchQueue, GlobalQueueIdentifier};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send};
use objc2_foundation::{NSError, NSString};
use objc2_system_extensions::{
    OSSystemExtensionErrorCode, OSSystemExtensionManager, OSSystemExtensionProperties,
    OSSystemExtensionReplacementAction, OSSystemExtensionRequest, OSSystemExtensionRequestDelegate,
    OSSystemExtensionRequestResult,
};

/// Where activating or removing the extension stands, this run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Nothing asked yet.
    Idle,
    /// Asked macOS to activate it.
    Activating,
    /// Waiting for the user to allow it in System Settings.
    NeedsApproval,
    /// Active: apps list the camera.
    Active,
    /// Active once the Mac restarts.
    AfterRestart,
    /// Asked macOS to remove it.
    Removing,
    Removed,
    /// What went wrong, said for the user.
    Failed(String),
}

static STATE: Mutex<State> = Mutex::new(State::Idle);

fn set(state: State) {
    tracing::info!(?state, "virtual camera extension");
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = state;
}

/// Where activating or removing the extension stands.
pub fn state() -> State {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The extension inside this app: its bundle id (its folder's name), `None` in a build without it.
pub fn embedded() -> Option<String> {
    let contents = std::env::current_exe().ok()?.parent()?.parent()?.to_path_buf();
    std::fs::read_dir(contents.join("Library/SystemExtensions"))
        .ok()?
        .flatten()
        .find_map(|e| e.file_name().to_str()?.strip_suffix(".systemextension").map(str::to_string))
}

/// Whether Lightair runs from /Applications, the only place macOS activates extensions from.
pub fn in_applications() -> bool {
    std::env::current_exe().and_then(std::fs::canonicalize).is_ok_and(|exe| exe.starts_with("/Applications"))
}

/// Opens System Settings › General › Login Items & Extensions, where the camera is allowed
/// (Camera Extensions).
pub fn open_settings() {
    let _ = std::process::Command::new("/usr/bin/open")
        .arg("x-apple.systempreferences:com.apple.LoginItems-Settings.extension")
        .spawn();
}

/// Asks macOS to activate the extension (a newer one replaces the one active), unless that's
/// already under way or done this run. The answer comes later: [`state`].
pub fn activate() {
    let Some(id) = embedded() else { return };
    {
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*state, State::Activating | State::NeedsApproval | State::Active | State::AfterRestart) {
            return;
        }
        *state = State::Activating;
    }
    submit(&id, false);
}

/// Asks macOS to remove the extension (it may ask for an administrator's approval).
pub fn remove() {
    let Some(id) = embedded() else { return };
    set(State::Removing);
    submit(&id, true);
}

fn submit(id: &str, removing: bool) {
    let queue = DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(DispatchQoS::Utility));
    let id = NSString::from_str(id);
    let delegate = Delegate::new(removing);
    unsafe {
        let request = if removing {
            OSSystemExtensionRequest::deactivationRequestForExtension_queue(&id, &queue)
        } else {
            OSSystemExtensionRequest::activationRequestForExtension_queue(&id, &queue)
        };
        request.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        OSSystemExtensionManager::sharedManager().submitRequest(&request);
    }
    // The request holds its delegate weakly: kept for the rest of the run (a few bytes, a few
    // requests at most).
    std::mem::forget(delegate);
}

/// What a failed request means, for the user.
fn failure(error: &NSError, removing: bool) -> String {
    let code = OSSystemExtensionErrorCode(error.code());
    let detail = error.localizedDescription().to_string();
    tracing::warn!(code = code.0, %detail, removing, "virtual camera extension request failed");
    match code {
        OSSystemExtensionErrorCode::UnsupportedParentBundleLocation => NOT_IN_APPLICATIONS.into(),
        OSSystemExtensionErrorCode::ForbiddenBySystemPolicy => {
            "This Mac's policy doesn't allow the virtual camera (a management profile may block camera extensions)."
                .into()
        }
        OSSystemExtensionErrorCode::AuthorizationRequired => {
            "macOS needs an administrator's approval to change the virtual camera.".into()
        }
        OSSystemExtensionErrorCode::RequestCanceled | OSSystemExtensionErrorCode::RequestSuperseded => {
            "The virtual camera's installation was cancelled.".into()
        }
        OSSystemExtensionErrorCode::ExtensionNotFound if removing => "The virtual camera isn't installed.".into(),
        OSSystemExtensionErrorCode::MissingEntitlement
        | OSSystemExtensionErrorCode::CodeSignatureInvalid
        | OSSystemExtensionErrorCode::ValidationFailed => format!("macOS refused the virtual camera ({detail})."),
        _ if removing => format!("The virtual camera wasn't removed: {detail}"),
        _ => format!("The virtual camera didn't install: {detail}"),
    }
}

/// Said when Lightair doesn't run from /Applications.
pub const NOT_IN_APPLICATIONS: &str = "macOS installs the virtual camera only for apps in the Applications folder: \
     move Lightair there, open it from there and start the camera again.";

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and Delegate doesn't implement Drop.
    #[unsafe(super(NSObject))]
    #[name = "LightairCameraExtensionRequest"]
    // whether it's for removing the extension
    #[ivars = bool]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl OSSystemExtensionRequestDelegate for Delegate {
        // asked only when the versions differ: this app's is the one to keep
        #[unsafe(method(request:actionForReplacingExtension:withExtension:))]
        fn replacing(
            &self,
            _request: &OSSystemExtensionRequest,
            existing: &OSSystemExtensionProperties,
            ext: &OSSystemExtensionProperties,
        ) -> OSSystemExtensionReplacementAction {
            unsafe {
                tracing::info!(
                    from = %existing.bundleShortVersion(),
                    from_build = %existing.bundleVersion(),
                    to = %ext.bundleShortVersion(),
                    to_build = %ext.bundleVersion(),
                    "virtual camera extension: replacing"
                );
            }
            OSSystemExtensionReplacementAction::Replace
        }

        #[unsafe(method(requestNeedsUserApproval:))]
        fn needs_approval(&self, _request: &OSSystemExtensionRequest) {
            set(State::NeedsApproval);
        }

        #[unsafe(method(request:didFinishWithResult:))]
        fn finished(&self, _request: &OSSystemExtensionRequest, result: OSSystemExtensionRequestResult) {
            let removing = *self.ivars();
            set(match (removing, result == OSSystemExtensionRequestResult::WillCompleteAfterReboot) {
                (true, _) => State::Removed,
                (false, true) => State::AfterRestart,
                (false, false) => State::Active,
            });
        }

        #[unsafe(method(request:didFailWithError:))]
        fn failed(&self, _request: &OSSystemExtensionRequest, error: &NSError) {
            set(State::Failed(failure(error, *self.ivars())));
        }
    }
);

impl Delegate {
    fn new(removing: bool) -> Retained<Self> {
        let this = Self::alloc().set_ivars(removing);
        unsafe { msg_send![super(this), init] }
    }
}
