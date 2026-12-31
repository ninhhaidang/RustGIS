use super::{
    Effects, Review,
    plan::{Node, Plan, PluginPin},
};
use std::sync::Arc;

/// Exact in-memory authentication state. Never serialized, displayed or used as a public label.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct RuntimeAccounts {
    arcgis: crate::render::rustgis_tiles::arcgis_auth::AccountIdentity,
    earthdata: crate::render::rustgis_tiles::earthdata::AccountIdentity,
    copernicus: crate::render::rustgis_tiles::copernicus::AccountIdentity,
    web: crate::render::rustgis_tiles::logins::AccountIdentity,
}
impl RuntimeAccounts {
    /// Dynamic commands may choose multiple URLs, so their entire active stores are bound.
    pub(super) fn capture(s: &crate::Session) -> Result<Self, String> {
        Ok(Self {
            arcgis: crate::render::rustgis_tiles::arcgis_auth::account_identity()?,
            earthdata: crate::render::rustgis_tiles::earthdata::account_identity()?,
            copernicus: crate::render::rustgis_tiles::copernicus::account_identity()?,
            web: crate::render::rustgis_tiles::logins::account_identity(s.web_logins.session_id())?,
        })
    }
    /// A rotation/replacement, including renewal, invalidates old consent and held sends.
    pub(super) fn is_current(&self) -> bool {
        self.arcgis.is_current() && self.earthdata.is_current() && self.copernicus.is_current() && self.web.is_current()
    }
    /// Whether the only account that changed is Earthdata's, by its remembered token being read.
    pub(super) fn restored_since(&self) -> bool {
        self.arcgis.is_current() && self.copernicus.is_current() && self.web.is_current() && self.earthdata.restored_since()
    }
    /// Refreshes only this session's web login snapshot after an export's `opens` step activated
    /// a remembered login; every other store stays bound to admission.
    pub(super) fn with_current_web(&self, s: &crate::Session) -> Result<Self, String> {
        Ok(Self {
            arcgis: self.arcgis.clone(),
            earthdata: self.earthdata.clone(),
            copernicus: self.copernicus.clone(),
            web: crate::render::rustgis_tiles::logins::account_identity(s.web_logins.session_id())?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Principal {
    User,
    Assistant,
    Agent { access: AgentAccess, users_project: bool },
    Plugin { id: String },
    Item { kind: &'static str, name: String },
    Peer,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentAccess {
    Refuse,
    Review,
    Allow,
    /// Standalone MCP’s original --yes grant, subject to the level policy’s file and SQL limits.
    CliYes,
    Full,
    /// Apply the same levels as the built-in assistant, with agent undo ownership.
    Level(AssistantAccess),
}
/// How much an assistant or connected agent does through RustGIS without asking.
/// Never saved with a project; a new [`Scope::assistant`] asks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AssistantAccess {
    /// Project edits run; files and the internet ask, and may be remembered; the rest asks.
    #[default]
    Ask,
    /// Also adds data from files in the saved project's folder and exports to new files there
    /// ([`crate::Session::assistant_project_folder`]); without a folder, as [`Self::Ask`].
    ProjectFolder,
    /// Files, the internet, scripts and installed plugins run too. SQL and protected files still ask. Installing plugins and
    /// other programs, sign-ins, saved credentials, app settings and replacing the project still ask.
    Full,
}
/// Live authority, checked at dispatch and at the actual start and application of late work.
pub trait Revocation: Send + Sync {
    /// Answers from live adapter state at each new start or application, including workers.
    fn allows(&self, effects: Effects) -> bool;
}
#[derive(Clone)]
pub struct Scope {
    pub(super) kind: Kind,
    pub(super) owner: Owner,
    pub(super) live: Option<Arc<dyn Revocation>>,
}
#[derive(Clone)]
pub(super) enum Kind {
    User,
    Assistant(AssistantAccess),
    Agent { access: AgentAccess, users_project: bool, actor: Option<String> },
    Plugin { pin: PluginPin, within: Box<Kind> },
    Item { kind: &'static str, name: String, within: Box<Kind> },
    Peer,
}
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Owner {
    pub kind: &'static str,
    pub id: String,
}
impl Kind {
    /// Whether this caller is an agent (the assistant, an MCP client or the relay), through any
    /// plugin or item it runs: one whose working folder the user doesn't see (#3390).
    pub(super) fn is_agent(&self) -> bool {
        match self {
            Kind::Assistant(_) | Kind::Agent { .. } => true,
            Kind::Plugin { within, .. } | Kind::Item { within, .. } => within.is_agent(),
            Kind::User | Kind::Peer => false,
        }
    }
    /// Whether a model wrote this caller's calls itself: the Assistant's or an MCP agent's (any
    /// access level), not a plugin or saved item it runs, whose calls their authors wrote.
    pub(super) fn model_written(&self) -> bool {
        matches!(self, Kind::Assistant(_) | Kind::Agent { .. })
    }
    /// Whether a scope of this kind may exercise reserved connection/account authority in the
    /// operation `node` it is running (an Assistant or an agent below full access only in one it
    /// was approved for it).
    pub(super) fn allows_reserved(&self, node: Option<&Node>) -> bool {
        match self {
            Kind::User | Kind::Agent { access: AgentAccess::Full, .. } => true,
            Kind::Assistant(_) | Kind::Agent { access: AgentAccess::Level(_), .. } => {
                node.is_some_and(|n| n.effects.contains(super::Effect::Reserved))
            }
            Kind::Peer | Kind::Agent { .. } | Kind::Item { .. } | Kind::Plugin { .. } => false,
        }
    }
}
impl Scope {
    /// The access level shared by assistant and agent ingress.
    pub(super) fn access_level(&self) -> Option<AssistantAccess> {
        match self.kind {
            Kind::Assistant(level) | Kind::Agent { access: AgentAccess::Level(level), .. } => Some(level),
            _ => None,
        }
    }
    /// Undo attribution follows the initiating agent through plugin/item narrowing.
    pub(super) fn actor(&self) -> Option<String> {
        fn actor(kind: &Kind) -> Option<&str> {
            match kind {
                Kind::Agent { actor, .. } => actor.as_deref(),
                Kind::Plugin { within, .. } | Kind::Item { within, .. } => actor(within),
                _ => None,
            }
        }
        actor(&self.kind).map(str::to_owned)
    }
    /// Names one assistant conversation and its revocable lifetime. It asks
    /// ([`AssistantAccess::Ask`]) unless [`Scope::with_access`] says otherwise.
    pub fn assistant(conversation: u64, live: Arc<dyn Revocation>) -> Self {
        let kind = Kind::Assistant(AssistantAccess::Ask);
        Self { kind, owner: Owner { kind: "assistant", id: conversation.to_string() }, live: Some(live) }
    }
    /// The assistant's scope at the access the user has chosen, read afresh for each call. Other
    /// callers' scopes are left as they are.
    pub fn with_access(mut self, access: AssistantAccess) -> Self {
        if let Kind::Assistant(held) = &mut self.kind {
            *held = access;
        }
        self
    }
    /// Names an explicit ingress grant, actor and access setting; payload JSON cannot create it.
    pub fn agent(access: AgentAccess, users_project: bool, grant: &str, actor: Option<String>, live: Arc<dyn Revocation>) -> Self {
        Self { kind: Kind::Agent { access, users_project, actor }, owner: Owner { kind: "agent", id: grant.into() }, live: Some(live) }
    }
    /// Names project-text exchange as untrusted peer provenance.
    pub fn peer() -> Self {
        Self { kind: Kind::Peer, owner: Owner { kind: "peer", id: String::new() }, live: None }
    }
    /// Returns a display/debug identity without exposing authority construction fields.
    pub fn principal(&self) -> Principal {
        match &self.kind {
            Kind::User => Principal::User,
            Kind::Assistant(_) => Principal::Assistant,
            Kind::Agent { access, users_project, .. } => Principal::Agent { access: *access, users_project: *users_project },
            Kind::Plugin { pin, .. } => Principal::Plugin { id: pin.0.manifest.id.clone() },
            Kind::Item { kind, name, .. } => Principal::Item { kind, name: name.clone() },
            Kind::Peer => Principal::Peer,
        }
    }
    /// Compares owner and narrowing chain, including exact plugin load incarnation.
    pub(super) fn same_caller(&self, other: &Self) -> bool {
        /// Recurses through plugin/item intersections without allowing a less restricted completion.
        fn same(a: &Kind, b: &Kind) -> bool {
            match (a, b) {
                (Kind::Plugin { pin: a, within: x }, Kind::Plugin { pin: b, within: y }) => a == b && same(x, y),
                (Kind::Item { kind: a, name: n, within: x }, Kind::Item { kind: b, name: m, within: y }) => a == b && n == m && same(x, y),
                (Kind::Plugin { .. } | Kind::Item { .. }, _) | (_, Kind::Plugin { .. } | Kind::Item { .. }) => false,
                _ => true,
            }
        }
        self.owner == other.owner && same(&self.kind, &other.kind)
    }
    /// The private conventional root used only when trusted native dispatch has no ingress scope.
    pub(super) fn user() -> Self {
        Self { kind: Kind::User, owner: Owner { kind: "user", id: String::new() }, live: None }
    }
    /// Lets adapters recheck live state immediately before their own late side effects.
    pub fn check_live(&self, effects: Effects) -> Result<(), String> {
        self.check(effects)
    }
    /// Checks adapter revocation and every plugin load in the narrowing chain.
    pub(super) fn check(&self, effects: Effects) -> Result<(), String> {
        if self.live.as_ref().is_some_and(|live| !live.allows(effects)) {
            return Err("this request's authority was revoked".into());
        }
        /// Checks current enabled plugin loads through nested item and plugin scopes.
        fn current(k: &Kind) -> bool {
            match k {
                Kind::Plugin { pin, within } => rustgis_plugins::is_current(&pin.0) && current(within),
                Kind::Item { within, .. } => current(within),
                _ => true,
            }
        }
        if !current(&self.kind) {
            return Err("the plugin was disabled, updated or removed since this request started".into());
        }
        Ok(())
    }
}
pub enum Outcome {
    Allowed,
    NeedsApproval(Pending),
    Refused(String),
}
pub struct Pending {
    pub(super) plan: Arc<Plan>,
    pub(super) review: Box<Review>,
    pub(super) request: String,
}
pub struct Permit {
    pub(super) plan: Arc<Plan>,
    pub(super) request: String,
}
#[derive(Clone, PartialEq)]
pub struct Remembered {
    pub(super) plan: Arc<Plan>,
}
impl Remembered {
    /// Prunes remembered operations after project replacement.
    pub fn belongs_to_generation(&self, generation: u64) -> bool {
        self.plan.opened == generation
    }
}
impl Pending {
    /// Borrows the sanitized card frozen when approval was first requested.
    pub fn review(&self) -> &Review {
        &self.review
    }
    /// Consumes this pending request into a non-cloneable, one-use permit.
    pub fn allow(self) -> Permit {
        Permit { plan: self.plan, request: self.request }
    }
    /// Retains exact consent only for rememberable Files/Network operations.
    pub fn remember(&self) -> Option<Remembered> {
        self.review.remember.then(|| Remembered { plan: self.plan.clone() })
    }
    /// Reuses an exact remembered plan only when this review still offers remembered consent.
    pub fn covered_by(&self, remembered: &Remembered) -> bool {
        self.review.remember && self.plan == remembered.plan
    }
    /// [`Self::covered_by`], and when it is covered, runs the remembered plan in place of this
    /// review's: the same plan, with the guards its first review fixed on its files. So a file
    /// swapped into RustGIS's own folders since that approval is refused as it is opened, where this
    /// review, seeing it there now, would fix none (#4128).
    pub fn adopt_remembered(&mut self, remembered: &Remembered) -> bool {
        let covered = self.covered_by(remembered);
        if covered {
            self.plan = remembered.plan.clone();
        }
        covered
    }
}
/// Engine-owned authority for an already authorized operation. Never reconstructed from JSON.
#[derive(Clone)]
pub(crate) struct Continuation {
    pub(super) scope: Scope,
    pub(super) node: Arc<Node>,
    pub(super) opened: u64,
    pub(super) map: u64,
    pub(super) epoch: Arc<std::sync::atomic::AtomicU64>,
    pub(super) accounts: serde_json::Value,
    pub(super) sources: Vec<(super::plan::LayerKey, serde_json::Value)>,
    pub(super) tables: Vec<(u32, serde_json::Value)>,
    pub(super) time_sources: Option<Vec<(u64, u32, String)>>,
    /// For a tool: the credits of the layers it reads, for those it makes (#5081).
    pub(crate) credits: Vec<String>,
    pub(super) s3: Option<Vec<crate::render::rustgis_tiles::s3::AccountIdentity>>,
}

impl Continuation {
    pub(crate) fn started_on(&self) -> crate::StartedOn {
        crate::StartedOn::new(self.opened, self.map, self.node.only_layer())
    }
}

/// A deferred local source open belongs to the project installed by its own command.
/// While evaluating its captured predicate, recognize that command's generation only.
#[cfg(not(target_arch = "wasm32"))]
pub(super) struct ReplacementEpoch {
    pub(super) epoch: Arc<std::sync::atomic::AtomicU64>,
    pub(super) previous: u64,
    pub(super) replacement: u64,
    pub(super) nodes: Vec<Arc<Node>>,
}

#[cfg(not(target_arch = "wasm32"))]
thread_local! {
    static REPLACEMENT_EPOCH: std::cell::RefCell<Option<Arc<ReplacementEpoch>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn replacement_still(
    replacement: ReplacementEpoch,
    still: rustgis_data::source::remote::Still,
) -> rustgis_data::source::remote::Still {
    use std::sync::atomic::Ordering;

    let replacement = Arc::new(replacement);
    Arc::new(move || {
        if replacement.epoch.load(Ordering::SeqCst) != replacement.replacement {
            return false;
        }
        struct Restore(Option<Arc<ReplacementEpoch>>);
        impl Drop for Restore {
            fn drop(&mut self) {
                REPLACEMENT_EPOCH.with(|epoch| *epoch.borrow_mut() = self.0.take());
            }
        }
        let _restore = Restore(REPLACEMENT_EPOCH.replace(Some(replacement.clone())));
        still()
    })
}

impl Continuation {
    /// Whether the operation this continues may exercise reserved connection/account authority.
    pub(super) fn allows_reserved(&self) -> bool {
        self.scope.kind.allows_reserved(Some(&*self.node))
    }
    /// Only an engine-created root native User may deliver owned tool snapshots this way.
    pub(crate) fn native_tool_owner(&self) -> bool {
        matches!(self.scope.kind, Kind::User)
    }
    /// Whether `text` appears anywhere this continuation retains of its invocation (tests only).
    #[cfg(test)]
    pub(crate) fn mentions(&self, text: &str) -> bool {
        let node = &self.node;
        [
            node.params.to_string(),
            serde_json::Value::Array(node.places.clone()).to_string(),
            serde_json::to_string(&node.display).unwrap_or_default(),
            self.accounts.to_string(),
        ]
        .iter()
        .any(|held| held.contains(text))
    }
    /// The open guard its admission fixed (#4005), for work it runs on another thread.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn open_guard(&self) -> Option<rustgis_data::open_guard::Guard> {
        self.node.open_guard.0.clone()
    }
    /// Distinguishes two invocations of the same command without exposing their raw nodes.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn same_run(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.node, &other.node)
    }
    /// Checks adapter revocation and every plugin load in the narrowing chain.
    pub(crate) fn check(&self) -> Result<(), String> {
        let current = self.epoch.load(std::sync::atomic::Ordering::SeqCst);
        if current != self.opened && !self.in_replacement(current) {
            return Err("this run belongs to a replaced project".into());
        }
        if self.s3.as_ref().is_some_and(|identities| identities.iter().any(|identity| !identity.is_current())) {
            return Err("the live storage account changed since this request started".into());
        }
        self.scope.check(self.node.effects)?;
        self.node.current()
    }

    fn in_replacement(&self, current: u64) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            REPLACEMENT_EPOCH.with(|epoch| {
                epoch.borrow().as_ref().is_some_and(|replacement| {
                    Arc::ptr_eq(&self.epoch, &replacement.epoch)
                        && self.opened == replacement.previous
                        && current == replacement.replacement
                        && replacement.nodes.iter().any(|node| Arc::ptr_eq(node, &self.node))
                })
            })
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = current;
            false
        }
    }
}
/// One-use completion for a native adapter's admitted asynchronous operation.
/// Fields and initiating authority are private; payloads cannot construct or widen it.
pub struct Deferred(pub(super) Continuation);

pub(crate) enum Narrow {
    Plugin(PluginPin),
    Item { kind: &'static str, name: String },
}
