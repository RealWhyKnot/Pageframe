use crate::NodeTree;
use crate::events::{DragMode, handle_dom_event};
use crate::font_metrics_cache::FontMetricsCache;
use crate::layout::construct::ConstructionTask;
use crate::layout::damage::{ALL_DAMAGE, ONLY_RELAYOUT};
use crate::mutator::ViewportMut;
use crate::net::{
    LocalFileGate, Resource, ResourceHandler, ResourceLoadResponse, StylesheetHandler,
    StylesheetLoader, may_read_local_files,
};
use crate::node::{ImageData, NodeFlags, RasterImageData, SpecialElementData, Status, TextBrush};
use crate::scrolling::ScrollAnimationState;
use crate::selection::TextSelection;
use crate::stylo_device::{DeviceChanges, initial_font, make_device};
use crate::stylo_to_cursor_icon::stylo_to_cursor_icon;
use crate::traversal::TreeTraverser;
use crate::url::DocumentUrl;
use crate::url_target::UrlTarget;
use crate::util::ImageType;
use crate::{
    DEFAULT_CSS, DocumentConfig, DocumentMutator, DummyHtmlParserProvider, ElementData,
    EventDriver, HtmlParserProvider, Node, NodeData, NoopEventHandler, StyleThreading,
    TextNodeData,
};
use cursor_icon::CursorIcon;
use linebender_resource_handle::Blob;
use markup5ever::{LocalName, local_name};
use num_traits::ToPrimitive;
use pageframe_traits::devtools::DevtoolSettings;
use pageframe_traits::events::{DomEvent, HitResult, UiEvent};
use pageframe_traits::navigation::{DummyNavigationProvider, NavigationProvider};
use pageframe_traits::net::{AbortSignal, DummyNetProvider, NetProvider, Request};
use pageframe_traits::node_id::NodeId;
use pageframe_traits::shell::{DummyShellProvider, ShellProvider, Viewport};
use parley::{FontContext, PlainEditorDriver};
use selectors::{Element, matching::QuirksMode};
use smallvec::SmallVec;
use std::any::Any;
use std::cell::RefCell;
use std::collections::{BTreeMap, Bound, HashMap, HashSet};
use std::ops::{Deref, DerefMut};
use std::rc::Rc;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{
    Arc, LazyLock, Mutex, MutexGuard, Once, OnceLock, RwLockReadGuard, RwLockWriteGuard,
};
use std::task::{Context as TaskContext, Waker};
use style::Atom;
use style::animation::DocumentAnimationSet;
use style::attr::{AttrIdentifier, AttrValue};
use style::computed_value_flags::ComputedValueFlags;
use style::data::{ElementData as StyloElementData, ElementStyles};
use style::invalidation::element::restyle_hints::RestyleHint;
use style::media_queries::MediaType;
use style::properties::ComputedValues;
use style::selector_parser::ServoElementSnapshot;
use style::servo_arc::Arc as ServoArc;
use style::values::GenericAtomIdent;
use style::values::computed::UserSelect;
use style::values::computed::ui::CursorKind;
use style::values::specified::box_::{DisplayInside, DisplayOutside};
use style::{
    device::Device,
    dom::{TDocument, TNode},
    media_queries::MediaList,
    selector_parser::SnapshotMap,
    shared_lock::{SharedRwLock, StylesheetGuards},
    stylesheets::{AllowImportRules, DocumentStyleSheet, Origin, Stylesheet},
    stylist::Stylist,
};
use style_dom::ElementState;
use stylo_taffy::CopyStyleGetters;
use thin_vec::ThinVec;
use url::Url;
use web_time::Instant;

#[cfg(feature = "parallel-construct")]
use thread_local::ThreadLocal;

/// A user-agent stylesheet, parsed with a read-only lock so that it can be shared between documents.
///
/// Documents with the same user-agent stylesheets (in the same order) also share Stylo's
/// cached user-agent cascade data. `@import` rules are ignored.
#[derive(Clone, Debug, PartialEq)]
pub struct UserAgentStylesheet(DocumentStyleSheet);

pub(crate) fn init_stylo_prefs() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        style_config::set_pref!("layout.css.flexbox-balance.enabled", true);
        style_config::set_pref!("layout.css.background-clip.text.enabled", true);
        style_config::set_pref!("layout.css.webkit-text-fill-color.enabled", true);
        style_config::set_pref!("layout.css.columns.enabled", true);
        style_config::set_pref!("layout.css.text-overflow.enabled", true);
        style_config::set_pref!("layout.css.basic-shape-shape.enabled", true);
        style_config::set_pref!("layout.css.tree-counting-functions.enabled", true);
        style_config::set_pref!("layout.css.progress-function.enabled", true);
        style_config::set_pref!("layout.css.font-variations.enabled", true);
        style_config::set_pref!("layout.css.text-indent-keywords.enabled", true);
        style_config::set_pref!("layout.css.text-wrap-style.balance.enabled", true);
        style_config::set_pref!("layout.css.text-wrap-style.pretty.enabled", true);
        style_config::set_pref!("layout.css.word-break.break-word.enabled", true);
        style_config::set_pref!("layout.css.has-selector.enabled", true);
        style_config::set_pref!("layout.css.nth-child-of.enabled", true);
        style_config::set_pref!("layout.css.container-queries.enabled", true);
        #[cfg(feature = "writing-mode")]
        {
            style_config::set_pref!("layout.css.writing-mode.enabled", true);
            style_config::set_pref!("layout.css.writing-mode.sideways.enabled", true);
        }

        // Properties that were previously enabled by the `layout.unimplemented` pref
        style_config::set_pref!("layout.css.appearance.enabled", true);
        style_config::set_pref!("layout.css.backdrop-filter.enabled", true);
        style_config::set_pref!("layout.css.contain.enabled", true);
        style_config::set_pref!("layout.css.content.alt-text.enabled", true);
        style_config::set_pref!("layout.css.corner-shape.enabled", true);
        style_config::set_pref!("layout.css.counters.enabled", true);
        style_config::set_pref!("layout.css.font-size-adjust.enabled", true);
        style_config::set_pref!("layout.css.forced-color-adjust.enabled", true);
        style_config::set_pref!("layout.css.masking.enabled", true);
        style_config::set_pref!("layout.css.math-properties.enabled", true);
        style_config::set_pref!("layout.css.motion-path.enabled", true);
        style_config::set_pref!("layout.css.overscroll-behavior.enabled", true);
        style_config::set_pref!("layout.css.scroll-driven-animations.enabled", true);
        style_config::set_pref!("layout.css.scroll-behavior.enabled", true);
        style_config::set_pref!("layout.css.scrollbar-styling.enabled", true);
        style_config::set_pref!("layout.css.text-decoration-inset.enabled", true);
        style_config::set_pref!("layout.css.text-overflow.enabled", true);
        style_config::set_pref!("layout.css.text-underline.enabled", true);
        style_config::set_pref!("layout.css.view-transitions.enabled", true);
        style_config::set_pref!("layout.css.writing-mode.text-orientation.enabled", true);
        style_config::set_pref!("layout.css.zoom.enabled", true);
        style_config::set_pref!("layout.threads", -1);
    });
}

const QUIRKS_CSS: &str = include_str!("../assets/quirks.css");

impl UserAgentStylesheet {
    #[must_use]
    pub fn parse(css: &str) -> Self {
        // Pref-gated UA declarations must be enabled before parsing.
        init_stylo_prefs();

        let lock = SharedRwLock::read_only();
        let data = Stylesheet::from_str(
            css,
            DocumentUrl::default().url_extra_data(),
            Origin::UserAgent,
            ServoArc::new(lock.wrap(MediaList::empty())),
            lock,
            None,
            None,
            QuirksMode::NoQuirks,
            AllowImportRules::No,
        );
        Self(DocumentStyleSheet(ServoArc::new(data)))
    }

    /// The default user-agent stylesheet ([`DEFAULT_CSS`]), parsed once.
    pub fn default_sheet() -> Self {
        static SHEET: LazyLock<UserAgentStylesheet> =
            LazyLock::new(|| UserAgentStylesheet::parse(DEFAULT_CSS));
        SHEET.clone()
    }

    fn quirks_sheet() -> Self {
        static SHEET: LazyLock<UserAgentStylesheet> =
            LazyLock::new(|| UserAgentStylesheet::parse(QUIRKS_CSS));
        SHEET.clone()
    }

    #[must_use]
    pub fn sheet(&self) -> &DocumentStyleSheet {
        &self.0
    }
}

pub enum DocGuard<'a> {
    Ref(&'a BaseDocument),
    RefCell(std::cell::Ref<'a, BaseDocument>),
    RwLock(RwLockReadGuard<'a, BaseDocument>),
    Mutex(MutexGuard<'a, BaseDocument>),
}

impl Deref for DocGuard<'_> {
    type Target = BaseDocument;
    #[inline]
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Ref(base_document) => base_document,
            Self::RefCell(refcell_guard) => refcell_guard,
            Self::RwLock(rw_lock_read_guard) => rw_lock_read_guard,
            Self::Mutex(mutex_guard) => mutex_guard,
        }
    }
}

pub enum DocGuardMut<'a> {
    Ref(&'a mut BaseDocument),
    RefCell(std::cell::RefMut<'a, BaseDocument>),
    RwLock(RwLockWriteGuard<'a, BaseDocument>),
    Mutex(MutexGuard<'a, BaseDocument>),
}

impl Deref for DocGuardMut<'_> {
    type Target = BaseDocument;
    #[inline]
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Ref(base_document) => base_document,
            Self::RefCell(refcell_guard) => refcell_guard,
            Self::RwLock(rw_lock_read_guard) => rw_lock_read_guard,
            Self::Mutex(mutex_guard) => mutex_guard,
        }
    }
}

impl DerefMut for DocGuardMut<'_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Self::Ref(base_document) => base_document,
            Self::RefCell(refcell_guard) => &mut *refcell_guard,
            Self::RwLock(rw_lock_read_guard) => &mut *rw_lock_read_guard,
            Self::Mutex(mutex_guard) => &mut *mutex_guard,
        }
    }
}

/// Abstraction over wrappers around [`BaseDocument`] to allow for them all to
/// be driven by `pageframe-shell`
pub trait Document: Any + 'static {
    fn inner(&self) -> DocGuard<'_>;
    fn inner_mut(&mut self) -> DocGuardMut<'_>;

    /// Update the [`Document`] in response to a [`UiEvent`] (click, keypress, etc)
    fn handle_ui_event(&mut self, event: UiEvent) {
        let mut doc = self.inner_mut();
        EventDriver::new(&mut *doc, NoopEventHandler).handle_ui_event(event);
        drop(doc);
    }

    /// Poll any pending async operations, and flush changes to the underlying [`BaseDocument`]
    fn poll(&mut self, task_context: Option<TaskContext>) -> bool {
        // Default implementation does nothing
        let _ = task_context;
        false
    }

    /// Get the [`Document`]'s id
    fn id(&self) -> usize {
        self.inner().id
    }
}

pub struct PlainDocument(pub BaseDocument);
impl Document for PlainDocument {
    fn inner(&self) -> DocGuard<'_> {
        DocGuard::Ref(&self.0)
    }
    fn inner_mut(&mut self) -> DocGuardMut<'_> {
        DocGuardMut::Ref(&mut self.0)
    }
}

impl Document for BaseDocument {
    fn inner(&self) -> DocGuard<'_> {
        DocGuard::Ref(self)
    }
    fn inner_mut(&mut self) -> DocGuardMut<'_> {
        DocGuardMut::Ref(self)
    }
}

impl Document for Rc<RefCell<BaseDocument>> {
    fn inner(&self) -> DocGuard<'_> {
        DocGuard::RefCell(self.borrow())
    }

    fn inner_mut(&mut self) -> DocGuardMut<'_> {
        DocGuardMut::RefCell(self.borrow_mut())
    }
}

pub enum DocumentEvent {
    ResourceLoad(ResourceLoadResponse),
    /// A navigation originating from within an iframe's sub-document
    /// (e.g. a link click), to be applied to the iframe identified by `node_id`.
    NavigateIframe {
        node_id: NodeId,
        url: Url,
    },
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "core document state flags accessed directly across pageframe-dom modules"
)]
pub struct BaseDocument {
    pub in_quirks_mode: bool,
    /// ID of the document
    id: usize,

    // Config
    /// Base url for resolving linked resources (stylesheets, images, fonts, etc)
    pub(crate) url: DocumentUrl,
    // Devtool settings. Currently used to render debug overlays
    pub(crate) devtool_settings: DevtoolSettings,
    // Viewport details such as the dimensions, HiDPI scale, and zoom factor,
    pub(crate) viewport: Viewport,
    /// CSS media type used to evaluate `@media` rules.
    pub(crate) media_type: MediaType,
    /// Changes to the stylist [`Device`] that have been requested since the
    /// last [`resolve`](Self::resolve), to be applied (coalesced into a single
    /// device rebuild) at the start of the next resolve.
    pub(crate) pending_device_changes: DeviceChanges,
    /// Strategy for Stylo's style traversal during `resolve`.
    pub(crate) style_threading: StyleThreading,
    /// Whether incremental layout is enabled for this document. When disabled,
    /// every node is treated as damaged on every `resolve`, so the same damage
    /// pipeline reconstructs and relays out the whole tree.
    pub(crate) incremental_layout: bool,
    /// How deeply this document is nested within other documents
    /// (0 for a root document). Used to limit `<iframe>` nesting depth.
    pub(crate) subdocument_depth: usize,

    // Events
    pub(crate) tx: Sender<DocumentEvent>,
    // rx will always be Some, except temporarily while processing events
    pub(crate) rx: Option<Receiver<DocumentEvent>>,

    /// A slotmap-backed tree of nodes
    ///
    /// We pin the tree to a guarantee to the nodes it creates that the tree is stable in memory.
    /// There is no way to create the tree - publicly or privately - that would invalidate that invariant.
    pub(crate) nodes: Box<NodeTree>,

    /// The id of the root node (a Document node)
    pub(crate) root_node_id: NodeId,

    // Stylo
    /// The Stylo engine
    pub(crate) stylist: Stylist,
    pub(crate) animations: DocumentAnimationSet,
    pub(crate) web_animations: crate::web_animations::WebAnimationSet,
    /// Stylo shared lock
    pub(crate) guard: SharedRwLock,
    /// Stylo invalidation map. We insert into this map prior to mutating nodes.
    pub(crate) snapshots: SnapshotMap,

    // Parley contexts
    /// A Parley font context
    pub(crate) font_ctx: Arc<Mutex<parley::FontContext>>,
    pub(crate) font_metrics_cache: Arc<FontMetricsCache>,
    #[cfg(feature = "parallel-construct")]
    /// Thread-and-document-local copies to the font context
    pub(crate) thread_font_contexts: ThreadLocal<RefCell<Box<FontContext>>>,
    /// A Parley layout context
    pub(crate) layout_ctx: parley::LayoutContext<TextBrush>,

    /// The real (non-anonymous) node which is currently hovered (if any).
    /// Anonymous layout nodes are never stored here. Their ids change when the
    /// box tree is rebuilt.
    pub(crate) hover_node_id: Option<NodeId>,
    /// The precise (may be anonymous) layout node under the pointer (if any).
    /// This can be invalidated by box-tree reconstruction, and is re-resolved against
    /// fresh layout at the end of every `resolve` pass.
    pub(crate) hover_hit_node_id: Option<NodeId>,
    /// Whether the node which is currently hovered is a text node/span
    pub(crate) hover_node_is_text: bool,
    /// The last known pointer position in client coordinates (viewport-relative, unscrolled).
    pub(crate) last_client_pointer_position: Option<taffy::Point<f32>>,
    /// The node which is currently focussed (if any)
    pub(crate) focus_node_id: Option<NodeId>,
    pub(crate) space_key_target: Option<NodeId>,
    pub(crate) url_target: UrlTarget,
    pub(crate) top_layer: Vec<NodeId>,
    pub(crate) backdrop_styles: HashMap<NodeId, ServoArc<ComputedValues>>,
    pub(crate) modal_openers: HashMap<NodeId, NodeId>,
    /// The node which is currently active (if any)
    pub(crate) active_node_id: Option<NodeId>,
    /// The node which recieved a mousedown event (if any)
    pub(crate) mousedown_node_id: Option<NodeId>,
    /// The last time a mousedown was made (for double-click detection)
    pub(crate) last_mousedown_time: Option<Instant>,
    /// The position where mousedown occurred (for selection drags and double-click detection)
    pub(crate) mousedown_position: taffy::Point<f32>,
    /// How many clicks have been made in quick succession
    pub(crate) click_count: u16,
    pub(crate) select_popup: Option<crate::select_popup::SelectPopup>,
    /// Whether we're currently in a text selection drag (moved 2px+ from mousedown)
    pub(crate) drag_mode: DragMode,
    /// The scrollbar thumb currently under the pointer, if any
    pub(crate) hovered_scrollbar: Option<crate::node::ScrollbarRef>,
    pub(crate) hovered_resizer: Option<NodeId>,
    /// When each scroll container's overlay scrollbars were last shown
    /// (scrolled, or the pointer left the thumb); drives their fade-out
    pub(crate) scrollbar_activity: HashMap<NodeId, Instant>,
    /// Whether and what kind of scroll animation is currently in progress
    pub(crate) scroll_animation: ScrollAnimationState,

    /// Text selection state (for non-input text)
    pub(crate) text_selection: TextSelection,

    // TODO: collapse animating state into a bitflags
    /// Whether there are active CSS animations/transitions (so we should re-render every frame)
    pub(crate) has_active_animations: bool,
    pub(crate) has_canvas: bool,
    pub(crate) canvas_dirty: bool,
    /// Whether there are subdocuments that are animating (so we should re-render every frame)
    pub(crate) subdoc_is_animating: bool,
    pub(crate) has_resolved_once: bool,
    pub(crate) resolve_dirty: bool,
    pub(crate) generated_content_dirty: bool,
    pub(crate) container_nodes: HashSet<NodeId>,

    /// Map of id attribute values to node IDs for fast lookups.
    /// May contain multiple nodes for the same id: `get_element_by_id`
    /// returns the first in tree order.
    pub(crate) nodes_to_id: HashMap<String, SmallVec<[NodeId; 1]>>,
    pub(crate) generated_content: crate::layout::generated_content::GeneratedContent,
    /// Map of `<style>` and `<link>` node IDs to their associated stylesheet
    pub(crate) nodes_to_stylesheet: BTreeMap<NodeId, DocumentStyleSheet>,
    /// Incremented whenever `nodes_to_stylesheet` changes (a stylesheet is
    /// added, replaced or removed), so that CSSOM wrappers can detect that
    /// their cached rule data is stale.
    pub(crate) stylesheet_generation: u64,
    pub(crate) constructed_sheets: crate::constructed_sheets::ConstructedSheets,
    /// Map from form control node ID's to their associated forms node ID's
    pub(crate) controls_to_form: HashMap<NodeId, NodeId>,
    pub(crate) form_validation: crate::form_validation::FormValidationState,
    /// Nodes that contain sub documents
    pub(crate) sub_document_nodes: HashSet<NodeId>,
    /// Load state (abort controller and in-flight request id) for each
    /// `<iframe>` element whose sub-document is loaded automatically
    pub(crate) iframe_loads: HashMap<NodeId, crate::iframe::IframeLoad>,
    pub(crate) accessibility_dirty: AtomicBool,
    /// Set of changed nodes for updating the accessibility tree
    pub(crate) deferred_construction_nodes: Vec<ConstructionTask>,

    /// Nodes that contain custom widgets
    #[cfg(feature = "custom-widget")]
    pub(crate) custom_widget_nodes: HashSet<NodeId>,
    /// Rendering resources allocated by custom widgets that should be deallocated during the next render
    #[cfg(feature = "custom-widget")]
    pub(crate) pending_resource_deallocations: Vec<pageframe_render::ResourceId>,

    /// Cache of loaded images, keyed by URL. Allows reusing images across multiple
    /// elements without re-fetching from the network.
    pub(crate) image_cache: crate::image_cache::DocumentImageCache,

    /// Tracks in-flight image requests. When an image is being fetched, additional
    /// requests for the same URL are queued here instead of starting new fetches.
    /// Value is a list of (`node_id`, `image_type`) pairs waiting for the image.
    pub(crate) pending_images: HashMap<String, Vec<(NodeId, ImageType)>>,

    /// Nodes whose `background-image`/`mask-image`/`border-image-source` layers need flushing to
    /// dedicated storage on the node because their style changed (populated by
    /// the style traversal and by pseudo-element box construction).
    pub(crate) pending_style_image_nodes: Vec<NodeId>,
    pub(crate) pending_placeholder_hosts: Vec<NodeId>,

    // Tracks in-flight "critical" resources (e.g. stylesheets linked from the `<head>`),
    // keyed by request id
    pub(crate) pending_critical_resources: HashSet<usize>,
    page_hidden: bool,
    local_files: Arc<AtomicBool>,

    // Service providers
    /// Network provider. Can be used to fetch assets.
    pub net_provider: Arc<dyn NetProvider>,
    /// Navigation provider. Can be used to navigate to a new page (bubbles up the event
    /// on e.g. clicking a Link)
    pub navigation_provider: Arc<dyn NavigationProvider>,
    /// Shell provider. Can be used to request a redraw or set the cursor icon
    pub shell_provider: Arc<dyn ShellProvider>,
    /// HTML parser provider. Used to parse HTML for setInnerHTML
    pub html_parser_provider: Arc<dyn HtmlParserProvider>,
    /// Carried on every sub-resource `Request` this document issues; aborting
    /// it cancels all in-flight fetches tied to this document. Set via
    /// [`DocumentConfig::abort_signal`].
    pub(crate) abort_signal: Option<AbortSignal>,
    /// Devtools provider notified of DOM mutations. Set via
    /// [`DocumentConfig::devtools_provider`] or [`Self::set_devtools_provider`].
    #[cfg(feature = "devtools")]
    pub(crate) devtools_provider: Option<Arc<dyn pageframe_traits::devtools::DevtoolsProvider>>,
    /// Title shown for this document in devtools (instead of its `<title>`).
    /// Set via [`Self::set_devtools_title`].
    #[cfg(feature = "devtools")]
    pub(crate) devtools_title: Option<String>,
    /// Reusable buffers for document-wide passes.
    pub(crate) scratch: DocumentScratch,
    paint_epoch_counter: u64,
    global_paint_epoch: u64,
    retained_scene_cache: RefCell<Option<Box<dyn Any + Send>>>,
}

/// Buffers reused across runs of document-wide passes to avoid reallocating
/// them. Recursive passes use them as stacks: each level pushes above the
/// length it found and truncates back to it before returning.
#[derive(Default)]
pub(crate) struct DocumentScratch {
    /// `(paint order, node)` pairs of the paint lists under construction in
    /// `build_paint_tree_impl`.
    pub(crate) keyed_children: Vec<((i32, i32), NodeId)>,
    pub(crate) layout_changed_nodes: Vec<(NodeId, bool)>,
}

static NEXT_DOCUMENT_ID: AtomicUsize = AtomicUsize::new(1);

struct SharedBaseFonts {
    font_ctx: FontContext,
    generic_family_names: Vec<(parley::fontique::GenericFamily, String)>,
}

static SHARED_BASE_FONTS: LazyLock<SharedBaseFonts> = LazyLock::new(|| {
    use parley::fontique::{Collection, CollectionOptions, GenericFamily, SourceCache};
    let mut font_ctx = FontContext {
        source_cache: SourceCache::new_shared(),
        collection: Collection::new(CollectionOptions {
            shared: false,
            system_fonts: cfg!(all(feature = "system-fonts", not(target_arch = "wasm32"))),
        }),
    };
    crate::script_fallback::prefer_browser_script_fallbacks(&mut font_ctx.collection);
    let generic_family_names = [
        GenericFamily::Serif,
        GenericFamily::SansSerif,
        GenericFamily::Monospace,
        GenericFamily::Cursive,
        GenericFamily::Fantasy,
        GenericFamily::SystemUi,
    ]
    .into_iter()
    .filter_map(|generic| {
        let first = font_ctx.collection.generic_families(generic).next()?;
        Some((generic, font_ctx.collection.family_name(first)?.to_owned()))
    })
    .collect();
    SharedBaseFonts {
        font_ctx,
        generic_family_names,
    }
});

pub(crate) fn shared_generic_family_names() -> &'static [(parley::fontique::GenericFamily, String)]
{
    &SHARED_BASE_FONTS.generic_family_names
}

fn resolve_font_context(font_ctx: Option<FontContext>) -> Arc<Mutex<FontContext>> {
    let font_ctx = font_ctx.map_or_else(
        || SHARED_BASE_FONTS.font_ctx.clone(),
        |mut font_ctx| {
            font_ctx.source_cache.make_shared();
            font_ctx
        },
    );
    Arc::new(Mutex::new(font_ctx))
}

struct ResolvedProviders {
    base_url: DocumentUrl,
    local_files: Arc<AtomicBool>,
    net: Arc<dyn NetProvider>,
    navigation: Arc<dyn NavigationProvider>,
    shell: Arc<dyn ShellProvider>,
    html_parser: Arc<dyn HtmlParserProvider>,
}

fn resolve_providers(config: &mut DocumentConfig) -> ResolvedProviders {
    let base_url = config
        .base_url
        .take()
        .and_then(|url| DocumentUrl::from_str(&url).ok())
        .unwrap_or_default();
    let local_files = Arc::new(AtomicBool::new(may_read_local_files(&base_url)));
    let net = LocalFileGate::wrap(
        config
            .net_provider
            .take()
            .unwrap_or_else(|| Arc::new(DummyNetProvider)),
        &local_files,
    );
    let navigation = config
        .navigation_provider
        .take()
        .unwrap_or_else(|| Arc::new(DummyNavigationProvider));
    let shell = config
        .shell_provider
        .take()
        .unwrap_or_else(|| Arc::new(DummyShellProvider));
    let html_parser = config
        .html_parser_provider
        .take()
        .unwrap_or_else(|| Arc::new(DummyHtmlParserProvider));
    ResolvedProviders {
        base_url,
        local_files,
        net,
        navigation,
        shell,
        html_parser,
    }
}

struct DocumentCoreInit {
    id: usize,
    font_ctx: Arc<Mutex<FontContext>>,
    viewport: Viewport,
    media_type: MediaType,
    font_metrics_cache: Arc<FontMetricsCache>,
    stylist: Stylist,
    guard: SharedRwLock,
    nodes: Box<NodeTree>,
    providers: ResolvedProviders,
    tx: Sender<DocumentEvent>,
    rx: Receiver<DocumentEvent>,
}

fn init_document_core(config: &mut DocumentConfig) -> DocumentCoreInit {
    init_stylo_prefs();
    let id = NEXT_DOCUMENT_ID.fetch_add(1, Ordering::SeqCst);
    let font_ctx = resolve_font_context(config.font_ctx.take());
    let viewport = config.viewport.take().unwrap_or_default();
    let media_type = config.media_type.take().unwrap_or_else(MediaType::screen);
    let font_metrics_cache = Arc::new(FontMetricsCache::default());
    let device = make_device(
        &viewport,
        media_type.clone(),
        Arc::clone(&font_ctx),
        Arc::clone(&font_metrics_cache),
    );
    let stylist = Stylist::new(device, QuirksMode::NoQuirks);
    let guard = SharedRwLock::new();
    let mut nodes = Box::new(NodeTree::new(guard.clone()));
    nodes.set_device_scale(viewport.scale());
    nodes.set_viewport_size(viewport_css_size(&viewport));
    let providers = resolve_providers(config);
    let (tx, rx) = channel();
    DocumentCoreInit {
        id,
        font_ctx,
        viewport,
        media_type,
        font_metrics_cache,
        stylist,
        guard,
        nodes,
        providers,
        tx,
        rx,
    }
}

impl BaseDocument {
    /// Create a new (empty) [`BaseDocument`] with the specified configuration
    #[must_use]
    pub fn new(mut config: DocumentConfig) -> Self {
        let core = init_document_core(&mut config);
        let url_target = UrlTarget::from_fragment(core.providers.base_url.fragment());

        let mut doc = Self {
            in_quirks_mode: false,
            id: core.id,
            tx: core.tx,
            rx: Some(core.rx),
            guard: core.guard,
            nodes: core.nodes,
            root_node_id: NodeId::default(),
            stylist: core.stylist,
            animations: DocumentAnimationSet::default(),
            web_animations: crate::web_animations::WebAnimationSet::default(),
            snapshots: SnapshotMap::new(),
            nodes_to_id: HashMap::new(),
            generated_content: HashMap::new(),
            viewport: core.viewport,
            media_type: core.media_type,
            pending_device_changes: DeviceChanges::empty(),
            style_threading: config.style_threading,
            incremental_layout: config.incremental.unwrap_or(true),
            subdocument_depth: config.subdocument_depth,
            devtool_settings: DevtoolSettings::default(),
            url: core.providers.base_url,
            nodes_to_stylesheet: BTreeMap::new(),
            stylesheet_generation: 0,
            constructed_sheets: crate::constructed_sheets::ConstructedSheets::default(),
            font_ctx: core.font_ctx,
            font_metrics_cache: core.font_metrics_cache,
            #[cfg(feature = "parallel-construct")]
            thread_font_contexts: ThreadLocal::new(),
            layout_ctx: parley::LayoutContext::new(),
            hover_node_id: None,
            hover_hit_node_id: None,
            hover_node_is_text: false,
            last_client_pointer_position: None,
            focus_node_id: None,
            space_key_target: None,
            top_layer: Vec::new(),
            backdrop_styles: HashMap::new(),
            modal_openers: HashMap::new(),
            active_node_id: None,
            mousedown_node_id: None,
            has_active_animations: false,
            subdoc_is_animating: false,
            has_canvas: false,
            canvas_dirty: false,
            has_resolved_once: false,
            resolve_dirty: true,
            generated_content_dirty: true,
            container_nodes: HashSet::new(),
            sub_document_nodes: HashSet::new(),
            iframe_loads: HashMap::new(),
            #[cfg(feature = "custom-widget")]
            custom_widget_nodes: HashSet::new(),
            #[cfg(feature = "custom-widget")]
            pending_resource_deallocations: Vec::new(),
            accessibility_dirty: AtomicBool::new(false),
            deferred_construction_nodes: Vec::new(),
            image_cache: crate::image_cache::DocumentImageCache::default(),
            pending_images: HashMap::new(),
            pending_style_image_nodes: Vec::new(),
            pending_placeholder_hosts: Vec::new(),
            pending_critical_resources: HashSet::new(),
            page_hidden: false,
            local_files: core.providers.local_files,
            controls_to_form: HashMap::new(),
            form_validation: crate::form_validation::FormValidationState::default(),
            net_provider: core.providers.net,
            navigation_provider: core.providers.navigation,
            shell_provider: core.providers.shell,
            html_parser_provider: core.providers.html_parser,
            abort_signal: config.abort_signal,
            #[cfg(feature = "devtools")]
            devtools_provider: config.devtools_provider,
            #[cfg(feature = "devtools")]
            devtools_title: None,
            last_mousedown_time: None,
            mousedown_position: taffy::Point::ZERO,
            click_count: 0,
            select_popup: None,
            drag_mode: DragMode::None,
            hovered_scrollbar: None,
            hovered_resizer: None,
            scrollbar_activity: HashMap::new(),
            scroll_animation: ScrollAnimationState::None,
            text_selection: TextSelection::default(),
            scratch: DocumentScratch::default(),
            paint_epoch_counter: 1,
            global_paint_epoch: 1,
            retained_scene_cache: RefCell::new(None),
            url_target,
        };

        doc.init_root_node(config.ua_stylesheets);
        doc
    }

    fn init_root_node(&mut self, ua_stylesheets: Vec<UserAgentStylesheet>) {
        // Initialise document with root Document node
        self.root_node_id = self.create_node(NodeData::Document(Box::default()));
        self.root_node_mut().flags.insert(NodeFlags::IS_IN_DOCUMENT);

        for sheet in ua_stylesheets {
            self.add_user_agent_stylesheet(sheet);
        }

        // Stylo data on the root node container is needed to render the node
        let stylo_element_data = StyloElementData {
            styles: ElementStyles {
                primary: Some(
                    ComputedValues::initial_values_with_font_override(initial_font()).to_arc(),
                ),
                ..Default::default()
            },
            ..Default::default()
        };
        let stylo_data = self.root_node_mut().stylo_element_data_mut();
        *stylo_data.ensure_init_mut() = stylo_element_data;
    }

    /// Set the Document's networking provider
    pub fn set_net_provider(&mut self, net_provider: Arc<dyn NetProvider>) {
        self.net_provider = LocalFileGate::wrap(net_provider, &self.local_files);
    }

    /// Set the Document's navigation provider
    pub fn set_navigation_provider(&mut self, navigation_provider: Arc<dyn NavigationProvider>) {
        self.navigation_provider = navigation_provider;
    }

    /// Set the Document's shell provider
    pub fn set_shell_provider(&mut self, shell_provider: Arc<dyn ShellProvider>) {
        self.shell_provider = shell_provider;
    }

    pub fn is_page_hidden(&self) -> bool {
        self.page_hidden
    }

    pub fn set_page_hidden(&mut self, hidden: bool) -> bool {
        let changed = self.page_hidden != hidden;
        self.page_hidden = hidden;
        changed
    }

    /// Set (or clear) the Document's devtools provider, which is notified of DOM mutations
    #[cfg(feature = "devtools")]
    pub fn set_devtools_provider(
        &mut self,
        devtools_provider: Option<Arc<dyn pageframe_traits::devtools::DevtoolsProvider>>,
    ) {
        self.devtools_provider = devtools_provider;
    }

    /// The title shown for this document in devtools, if overridden with
    /// [`Self::set_devtools_title`]
    #[cfg(feature = "devtools")]
    pub fn devtools_title(&self) -> Option<&str> {
        self.devtools_title.as_deref()
    }

    /// Set (or clear) the title shown for this document in devtools (e.g. as
    /// the CDP target title). Defaults to the document's `<title>`, which an
    /// application's UI document may use for its window title instead.
    #[cfg(feature = "devtools")]
    pub fn set_devtools_title(&mut self, title: Option<String>) {
        self.devtools_title = title;
    }

    /// Set the Document's html parser provider
    pub fn set_html_parser_provider(&mut self, html_parser_provider: Arc<dyn HtmlParserProvider>) {
        self.html_parser_provider = html_parser_provider;
    }

    /// Set base url for resolving linked resources (stylesheets, images, fonts, etc)
    pub fn set_base_url(&mut self, url: &str) {
        self.url = DocumentUrl::from(Url::parse(url).expect("base URL must be valid"));
        let fragment = self.url.fragment().unwrap_or_default().to_owned();
        self.set_target_fragment(&fragment);
        self.local_files
            .store(may_read_local_files(&self.url), Ordering::Release);
        self.clear_retained_scene_cache();
        self.bump_global_paint_epoch();
    }

    pub(crate) fn next_paint_epoch(&mut self) -> u64 {
        self.paint_epoch_counter = self.paint_epoch_counter.wrapping_add(1).max(1);
        self.paint_epoch_counter
    }

    #[must_use]
    pub fn global_paint_epoch(&self) -> u64 {
        self.global_paint_epoch
    }

    pub fn bump_global_paint_epoch(&mut self) {
        self.global_paint_epoch = self.global_paint_epoch.wrapping_add(1).max(1);
    }

    pub fn with_retained_scene_cache<Cache: Any + Send + Default + 'static, ResultType>(
        &self,
        visit: impl FnOnce(&mut Cache) -> ResultType,
    ) -> ResultType {
        let mut slot = self.retained_scene_cache.borrow_mut();
        if !slot.as_deref().is_some_and(<dyn Any + Send>::is::<Cache>) {
            *slot = Some(Box::new(Cache::default()));
        }
        let cache = slot
            .as_deref_mut()
            .and_then(|entry| entry.downcast_mut::<Cache>())
            .unwrap_or_else(|| unreachable!("retained scene cache was just initialized"));
        visit(cache)
    }

    pub fn clear_retained_scene_cache(&self) {
        *self.retained_scene_cache.borrow_mut() = None;
    }

    /// The base url used for resolving linked resources (stylesheets, images, fonts, etc)
    pub fn base_url(&self) -> &Url {
        &self.url
    }

    pub fn guard(&self) -> &SharedRwLock {
        &self.guard
    }

    pub fn tree(&self) -> &NodeTree {
        &self.nodes
    }

    pub fn id(&self) -> usize {
        self.id
    }

    /// Wrapper around [`crate::net::stamped_request`]. Use the free function
    /// when `&self` would conflict with a held `&mut` borrow on a field.
    pub(crate) fn build_request(&self, url: url::Url) -> Request {
        crate::net::stamped_request(url, self.abort_signal.as_ref())
    }

    pub fn favicon_url(&self) -> Option<String> {
        self.tree().iter().find_map(|(_, node)| {
            let data = &node.data;
            if !data.is_element_with_tag_name(&local_name!("link")) {
                return None;
            }
            let rel = data.attr(local_name!("rel"))?;
            if !rel
                .split_ascii_whitespace()
                .any(|token| token.eq_ignore_ascii_case("icon"))
            {
                return None;
            }
            data.attr(local_name!("href")).map(str::to_string)
        })
    }

    pub fn get_node(&self, node_id: NodeId) -> Option<&Node> {
        self.nodes.get(node_id)
    }

    pub fn get_node_mut(&mut self, node_id: NodeId) -> Option<&mut Node> {
        self.nodes.get_mut(node_id)
    }

    pub fn get_focussed_node_id(&self) -> Option<NodeId> {
        self.focus_node_id
            .or(self.try_root_element().map(|el| el.id))
    }

    pub fn mutate(&mut self) -> DocumentMutator<'_> {
        DocumentMutator::new(self)
    }

    pub fn handle_dom_event<F: FnMut(DomEvent)>(
        &mut self,
        event: &mut DomEvent,
        dispatch_event: F,
    ) {
        handle_dom_event(self, event, dispatch_event);
    }

    pub fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    /// Find the label's bound input elements:
    /// the element id referenced by the "for" attribute of a given label element
    /// or the first input element which is nested in the label
    /// Note that although there should only be one bound element,
    /// we return all possibilities instead of just the first
    /// in order to allow the caller to decide which one is correct
    pub fn label_bound_input_element(&self, label_node_id: NodeId) -> Option<&Node> {
        let label_element = self.nodes[label_node_id].element_data()?;
        if let Some(target_element_dom_id) = label_element.attr(local_name!("for")) {
            TreeTraverser::new(self).find_map(|id| {
                let node = self.get_node(id)?;
                let element_data = node.element_data()?;
                if element_data.name.local != local_name!("input") {
                    return None;
                }
                let id = element_data.id.as_ref()?;
                if *id == *target_element_dom_id {
                    Some(node)
                } else {
                    None
                }
            })
        } else {
            TreeTraverser::new_with_root(self, label_node_id).find_map(|child_id| {
                let node = self.get_node(child_id)?;
                let element_data = node.element_data()?;
                if element_data.name.local == local_name!("input") {
                    Some(node)
                } else {
                    None
                }
            })
        }
    }

    pub fn toggle_checkbox(el: &mut ElementData) -> bool {
        let Some(is_checked) = el.checkbox_input_checked() else {
            return false;
        };
        let checked = !is_checked;
        el.set_checkbox_input_checked(checked);

        checked
    }

    pub fn toggle_radio(&mut self, target_radio_id: NodeId) {
        let group = self.radio_group(target_radio_id);
        for &node_id in &group {
            let checked = node_id == target_radio_id;
            self.snapshot_node_and(node_id, ElementState::CHECKED, |node| {
                if let Some(el) = node.element_data_mut() {
                    el.set_checkbox_input_checked(checked);
                }
                node.mark_ancestors_dirty();
            });
            self.invalidate_paint_epochs_for_node(node_id);
        }
        for member_id in group {
            self.flush_form_state(member_id);
        }
    }

    /// Toggle the `open` attribute of a `<details>` element, expanding or
    /// collapsing it. This is the default action triggered when the element's
    /// first `<summary>` child is activated.
    pub fn toggle_details_open(&mut self, details_id: NodeId) {
        use crate::qual_name;

        let node = &self.nodes[details_id];
        if !node.data.is_element_with_tag_name(&local_name!("details")) {
            return;
        }
        let is_open = node.data.has_attr(local_name!("open"));

        // Note: HTML attributes are in the empty (null) namespace, so the
        // QualName must not use the html namespace here, else it won't match
        // an `open` attribute created by the HTML parser.
        let mut mutator = self.mutate();
        if is_open {
            mutator.clear_attribute(details_id, qual_name!("open"));
        } else {
            mutator.set_attribute(details_id, qual_name!("open"), "");
        }
        drop(mutator);

        self.shell_provider.request_redraw();
    }

    pub fn set_style_property(&mut self, node_id: NodeId, name: &str, value: &str) {
        let node = &mut self.nodes[node_id];
        let did_change = node
            .element_data_mut()
            .expect("node must be an element")
            .set_style_property(name, value, &self.guard, self.url.url_extra_data());
        if did_change {
            node.set_restyle_hint(RestyleHint::RESTYLE_STYLE_ATTRIBUTE);
        }
    }

    pub fn remove_style_property(&mut self, node_id: NodeId, name: &str) {
        let node = &mut self.nodes[node_id];
        let did_change = node
            .element_data_mut()
            .expect("node must be an element")
            .remove_style_property(name, &self.guard, self.url.url_extra_data());
        if did_change {
            node.set_restyle_hint(RestyleHint::RESTYLE_STYLE_ATTRIBUTE);
        }
    }

    pub fn sub_document_node_ids(&self) -> Vec<NodeId> {
        self.sub_document_nodes.iter().copied().collect()
    }

    pub fn set_sub_document(&mut self, node_id: NodeId, sub_document: Box<dyn Document>) {
        self.nodes[node_id]
            .element_data_mut()
            .expect("node must be an element")
            .set_sub_document(sub_document);
        self.sub_document_nodes.insert(node_id);
    }

    pub fn remove_sub_document(&mut self, node_id: NodeId) {
        self.nodes[node_id]
            .element_data_mut()
            .expect("node must be an element")
            .remove_sub_document();
        self.sub_document_nodes.remove(&node_id);
        if let Some(load) = self.iframe_loads.remove(&node_id) {
            load.abort_controller.abort();
        }
    }

    /// Poll all sub-documents (see [`Document::poll`]), allowing them to make progress
    /// on any pending async operations (e.g. JavaScript timers). Hosts which poll a
    /// wrapper around a [`BaseDocument`] should call this from their `poll` implementation.
    ///
    /// Returns `true` if any sub-document reported changes.
    pub fn poll_subdocuments(&mut self, waker: Option<&Waker>) -> bool {
        let mut has_changes = false;
        for node_id in self.sub_document_nodes.iter().copied() {
            let Some(sub_doc) = self
                .nodes
                .get_mut(node_id)
                .and_then(|node| node.subdoc_mut())
            else {
                continue;
            };
            let task_context = waker.map(TaskContext::from_waker);
            has_changes |= sub_doc.poll(task_context);
        }
        has_changes
    }

    pub fn font_context(&self) -> Arc<Mutex<FontContext>> {
        Arc::clone(&self.font_ctx)
    }

    #[cfg(feature = "custom-widget")]
    pub fn custom_widget_node_ids(&self) -> Vec<NodeId> {
        self.custom_widget_nodes.iter().copied().collect()
    }

    #[cfg(feature = "custom-widget")]
    pub fn take_pending_resource_deallocations(&mut self) -> Vec<pageframe_render::ResourceId> {
        std::mem::take(&mut self.pending_resource_deallocations)
    }

    #[cfg(feature = "custom-widget")]
    pub fn set_custom_widget(&mut self, node_id: NodeId, widget: Box<dyn crate::Widget>) {
        self.nodes[node_id]
            .element_data_mut()
            .expect("node must be an element")
            .set_custom_widget(widget);
        self.custom_widget_nodes.insert(node_id);
    }

    #[cfg(feature = "custom-widget")]
    pub fn remove_custom_widget(&mut self, node_id: NodeId) {
        let resources_to_deallocate = self.nodes[node_id]
            .element_data_mut()
            .expect("node must be an element")
            .remove_custom_widget();
        self.pending_resource_deallocations
            .extend_from_slice(&resources_to_deallocate);
        self.custom_widget_nodes.remove(&node_id);
    }

    pub fn root_node(&self) -> &Node {
        &self.nodes[self.root_node_id]
    }

    pub fn root_node_mut(&mut self) -> &mut Node {
        &mut self.nodes[self.root_node_id]
    }

    pub fn try_root_element(&self) -> Option<&Node> {
        TDocument::as_node(&self.root_node()).first_element_child()
    }

    pub fn root_element(&self) -> &Node {
        TDocument::as_node(&self.root_node())
            .first_element_child()
            .expect("document must have a root element")
            .as_element()
            .expect("root child must be an element")
    }

    pub fn create_node(&mut self, node_data: NodeData) -> NodeId {
        let tree_ptr = std::ptr::from_mut::<NodeTree>(self.nodes.as_mut());

        let id = self
            .nodes
            .insert_with_key(|id| Node::new(tree_ptr, id, node_data));

        self.accessibility_dirty.store(true, Ordering::Relaxed);
        id
    }

    /// Remove a node from the node tree, clearing any interaction state
    /// (hover/active/focus/mousedown/selection/drag/scrollbar) that references
    /// it so that stale `NodeIds` are never dereferenced after the slot is freed.
    pub(crate) fn remove_node_from_tree(&mut self, node_id: NodeId) -> Option<Node> {
        self.form_validation.forget(node_id);
        self.clear_interaction_state_for_removed_node(node_id);
        #[cfg(feature = "custom-widget")]
        if self.custom_widget_nodes.remove(&node_id) {
            let resources = self
                .get_node_mut(node_id)
                .and_then(|node| node.element_data_mut())
                .map(ElementData::remove_custom_widget);
            if let Some(resources) = resources {
                self.pending_resource_deallocations
                    .extend_from_slice(&resources);
            }
        }
        let removed = self.nodes.remove(node_id);
        if removed.is_some() {
            self.accessibility_dirty.store(true, Ordering::Relaxed);
        }
        removed
    }

    /// The nearest element ancestor of `node_id` that is still in the
    /// document. Used to retarget hover/active state when the node they
    /// reference is removed. Tolerates already-removed ancestors (subtree
    /// teardown proceeds root-first) by giving up and returning `None`.
    fn nearest_surviving_element_ancestor(&self, node_id: NodeId) -> Option<NodeId> {
        let mut current = self.get_node(node_id)?.parent;
        while let Some(id) = current {
            let node = self.get_node(id)?;
            if node.is_element() && node.flags.is_in_document() {
                return Some(id);
            }
            current = node.parent;
        }
        None
    }

    /// Clear any interaction state (hover/active/focus/mousedown/selection/
    /// drag/scrollbar) that references `node_id`, which is being removed from
    /// the document, running the usual teardown steps. `node_id` must still be
    /// present in the slab.
    ///
    /// This matches browser semantics (`WebKit` `hoveredElementDidDetach` /
    /// `elementInActiveChainDidDetach`, Blink `HoveredElementDetached` /
    /// `ActiveChainNodeDetached`):
    /// - Hover and active retarget to the nearest surviving element ancestor
    ///   as a *transient bridge*: the HOVER/ACTIVE element-state bits along
    ///   the surviving chain stay lit (no one-frame gap in `:hover`/`:active`
    ///   styling), and the subsequent hover diff can unset exactly the right
    ///   bits. Hover is then re-resolved against the pointer position by
    ///   [`Self::refresh_hover`] at the end of the next resolve pass (the
    ///   analogue of `WebKit`'s "fake mouse move"), which corrects the bridge
    ///   value. That matters when the removed node overflowed its ancestor's
    ///   box and the pointer was outside the ancestor.
    /// - Focus resets to the body (encoded as `None`), running blur
    ///   side-effects (clearing focus element state and disabling IME for
    ///   text inputs).
    pub(crate) fn clear_interaction_state_for_removed_node(&mut self, node_id: NodeId) {
        if !self.nodes.contains_key(node_id) {
            return;
        }

        if self.hover_node_id == Some(node_id) {
            self.hover_node_id = self.nearest_surviving_element_ancestor(node_id);
            self.hover_node_is_text = false;
        }
        if self.hover_hit_node_id == Some(node_id) {
            self.hover_hit_node_id = None;
        }
        if self.active_node_id == Some(node_id) {
            self.active_node_id = self.nearest_surviving_element_ancestor(node_id);
        }
        if self.focus_node_id == Some(node_id) {
            let shell_provider = Arc::clone(&self.shell_provider);
            self.nodes[node_id].blur(shell_provider);
            // Nothing on the chain contains the focus anymore. Only the surviving
            // ancestors need a snapshot for restyling: nodes in the removed subtree had
            // theirs dropped already and may be freed entirely.
            let mut maybe_id = Some(node_id);
            while let Some(node) = maybe_id.and_then(|id| self.get_node(id)) {
                let id = node.id;
                maybe_id = node.parent;
                if node.flags.is_in_document() {
                    self.snapshot_node_and(id, ElementState::FOCUS_WITHIN, |node| {
                        node.remove_focus_within();
                    });
                } else {
                    self.nodes[id].remove_focus_within();
                }
            }
            self.space_key_target = None;
            self.focus_node_id = None;
            if self.select_popup.take().is_some() {
                self.bump_global_paint_epoch();
            }
            self.invalidate_paint_epochs_for_node(node_id);
        }
        if self.mousedown_node_id == Some(node_id) {
            self.mousedown_node_id = None;
        }
        if self.text_selection.anchor.node_or_parent == Some(node_id)
            || self.text_selection.focus.node_or_parent == Some(node_id)
        {
            self.text_selection.clear();
            self.bump_global_paint_epoch();
        }
        let mut overflow_control_changed = false;
        if self
            .hovered_scrollbar
            .is_some_and(|scrollbar| scrollbar.node_id == node_id)
        {
            self.hovered_scrollbar = None;
            overflow_control_changed = true;
        }
        if self.hovered_resizer == Some(node_id) {
            self.hovered_resizer = None;
            overflow_control_changed = true;
        }
        let drag_references_node = match &self.drag_mode {
            DragMode::Panning(state) => state.target == node_id,
            DragMode::ScrollbarDrag(state) => state.scrollbar.node_id == node_id,
            DragMode::Resize(state) => state.node_id == node_id,
            DragMode::Range(state) => state.node_id == node_id,
            DragMode::Selecting | DragMode::None => false,
        };
        if drag_references_node {
            self.drag_mode = DragMode::None;
            overflow_control_changed = true;
        }
        if self.scrollbar_activity.remove(&node_id).is_some() {
            overflow_control_changed = true;
        }
        if overflow_control_changed {
            self.invalidate_paint_epochs_for_node(node_id);
        }
    }

    pub(crate) fn drop_node_ignoring_parent(&mut self, node_id: NodeId) -> Option<Node> {
        self.drop_node_ignoring_parent_with(node_id, &mut |_| {})
    }

    /// Like [`Self::drop_node_ignoring_parent`], but calls `on_drop` with the id of
    /// every dropped node (the node itself and all of its descendants).
    pub(crate) fn drop_node_ignoring_parent_with(
        &mut self,
        node_id: NodeId,
        on_drop: &mut dyn FnMut(NodeId),
    ) -> Option<Node> {
        let mut node = self.remove_node_from_tree(node_id);
        if let Some(node) = &mut node {
            on_drop(node_id);
            if let Some(before) = node.before() {
                self.drop_node_ignoring_parent_with(before, on_drop);
            }
            if let Some(after) = node.after() {
                self.drop_node_ignoring_parent_with(after, on_drop);
            }

            for &child in &node.children {
                self.drop_node_ignoring_parent_with(child, on_drop);
            }

            // Anonymous blocks live only in the slab, so deallocate the ones this
            // node owns rather than leaking them.
            for &anon_id in node.anonymous_blocks() {
                self.deallocate_anonymous_block(anon_id);
            }
        }
        node
    }

    /// Deallocate an anonymous block created in a previous construction
    /// round, along with any anonymous blocks nested within it.
    pub(crate) fn deallocate_anonymous_block(&mut self, anon_id: NodeId) {
        // The block may already have been removed from the slab (e.g. a
        // whitespace-only anonymous block dropped during construction).
        if !self.nodes.contains_key(anon_id) {
            return;
        }

        // Free any anonymous blocks that this block owns before removing it.
        let nested = self.nodes[anon_id].take_anonymous_blocks();
        for nested_id in nested {
            self.deallocate_anonymous_block(nested_id);
        }

        self.remove_node_from_tree(anon_id);
    }

    pub fn has_changes(&self) -> bool {
        self.accessibility_dirty.load(Ordering::Relaxed)
    }

    pub fn create_text_node(&mut self, text: &str) -> NodeId {
        let content = text.to_string();
        let data = NodeData::Text(TextNodeData::new(content));
        self.create_node(data)
    }

    pub fn deep_clone_node(&mut self, node_id: NodeId) -> NodeId {
        // Load existing node
        let node = &self.nodes[node_id];
        let mut data = node.data.clone();

        match &mut data {
            NodeData::Element(elem) | NodeData::AnonymousBlock(elem) => {
                if let Some(arc) = elem.style_attribute.as_mut() {
                    let read_guard = self.guard().read();
                    let block = arc.read_with(&read_guard);
                    *arc = ServoArc::new(self.guard().wrap(block.clone()));
                }
            }
            _ => {}
        }

        let children = node.children.clone();

        // Create new node
        let new_node_id = self.create_node(data);

        // Recursively clone children
        let new_children: ThinVec<NodeId> = children
            .into_iter()
            .map(|child_id| self.deep_clone_node(child_id))
            .collect();
        for &child_id in &new_children {
            self.nodes[child_id].parent = Some(new_node_id);
        }
        self.nodes[new_node_id].children = new_children;
        self.nodes.sync_sibling_indices(new_node_id, 0);

        new_node_id
    }

    pub(crate) fn remove_and_drop_pe(&mut self, node_id: NodeId) -> Option<Node> {
        fn remove_pe_ignoring_parent(doc: &mut BaseDocument, node_id: NodeId) -> Option<Node> {
            let mut node = doc.remove_node_from_tree(node_id);
            if let Some(node) = &mut node {
                for &child in &node.children {
                    remove_pe_ignoring_parent(doc, child);
                }
                for &anon_id in node.anonymous_blocks() {
                    doc.deallocate_anonymous_block(anon_id);
                }
            }
            node
        }

        let node = remove_pe_ignoring_parent(self, node_id);

        // Update child_idx values
        if let Some(parent_id) = node.as_ref().and_then(|node| node.parent) {
            let parent = &mut self.nodes[parent_id];
            parent.children.retain(|id| *id != node_id);
            self.nodes.sync_sibling_indices(parent_id, 0);
        }

        node
    }

    pub(crate) fn resolve_url(&self, raw: &str) -> Option<url::Url> {
        self.url.resolve_relative(raw)
    }

    pub fn print_tree(&self) {
        crate::util::walk_tree(0, self.root_node());
    }

    pub fn print_subtree(&self, node_id: NodeId) {
        crate::util::walk_tree(0, &self.nodes[node_id]);
    }

    pub fn reload_resource_by_href(&mut self, href_to_reload: &str) {
        for &node_id in self.nodes_to_stylesheet.keys() {
            let node = &self.nodes[node_id];
            let Some(element) = node.element_data() else {
                continue;
            };

            if element.name.local == local_name!("link")
                && let Some(href) = element.attr(local_name!("href"))
                && href == href_to_reload
                && let Some(resolved_href) = self.resolve_url(href)
            {
                self.net_provider.fetch(
                    self.id(),
                    self.build_request(resolved_href.clone()),
                    ResourceHandler::boxed(
                        self.tx.clone(),
                        self.id,
                        Some(node_id),
                        Arc::clone(&self.shell_provider),
                        StylesheetHandler {
                            source_url: resolved_href,
                            guard: self.guard.clone(),
                            net_provider: Arc::clone(&self.net_provider),
                            abort_signal: self.abort_signal.clone(),
                        },
                    ),
                );
            }
        }
    }

    pub fn process_style_element(&mut self, target_id: NodeId) {
        let css = self.nodes[target_id].text_content();
        let css = html_escape::decode_html_entities(&css);
        let sheet = self.make_stylesheet(&css, Origin::Author);
        self.add_stylesheet_for_node(sheet, target_id);
    }

    #[must_use]
    pub fn quirks_mode(&self) -> QuirksMode {
        self.nodes.quirks_mode()
    }

    pub fn set_compat_mode(&mut self, mode: QuirksMode) {
        let quirks = mode == QuirksMode::Quirks;
        self.nodes.set_quirks_mode(mode);
        self.stylist.set_quirks_mode(mode);
        self.in_quirks_mode = quirks;
        self.resolve_dirty = true;
        let sheet = UserAgentStylesheet::quirks_sheet();
        if !quirks {
            self.remove_user_agent_stylesheet(&sheet);
            return;
        }
        let default = UserAgentStylesheet::default_sheet();
        let sheets: Vec<_> = self.useragent_stylesheets().cloned().collect();
        let Some(index) = sheets.iter().position(|other| *other == default.0) else {
            return;
        };
        if sheets.contains(&sheet.0) {
            return;
        }
        let guard = self.guard.read();
        match sheets.get(index + 1) {
            Some(next) => self
                .stylist
                .insert_stylesheet_before(sheet.0, next.clone(), &guard),
            None => self.stylist.append_stylesheet(sheet.0, &guard),
        }
    }

    pub fn remove_user_agent_stylesheet(&mut self, sheet: &UserAgentStylesheet) {
        if self
            .useragent_stylesheets()
            .any(|existing| *existing == sheet.0)
        {
            self.stylist
                .remove_stylesheet(sheet.0.clone(), &self.guard.read());
        }
    }

    /// The document's base URL
    pub fn url(&self) -> &url::Url {
        &self.url
    }

    /// Iterate over the author stylesheets (from `<style>` and `<link>` nodes)
    /// currently associated with this document
    pub fn author_stylesheets(&self) -> impl Iterator<Item = &DocumentStyleSheet> {
        self.nodes_to_stylesheet.values()
    }

    /// Iterate over the user-agent stylesheets currently associated with this document
    pub fn useragent_stylesheets(&self) -> impl Iterator<Item = &DocumentStyleSheet> {
        (0..self.stylist.sheet_count(Origin::UserAgent))
            .filter_map(|idx| self.stylist.sheet_at(Origin::UserAgent, idx))
    }

    /// Append a user-agent stylesheet. Adding a sheet that is already present is a no-op.
    pub fn add_user_agent_stylesheet(&mut self, sheet: UserAgentStylesheet) {
        if self
            .useragent_stylesheets()
            .any(|existing| *existing == sheet.0)
        {
            return;
        }
        self.stylist.append_stylesheet(sheet.0, &self.guard.read());
    }

    pub fn make_stylesheet(&self, css: impl AsRef<str>, origin: Origin) -> DocumentStyleSheet {
        let data = Stylesheet::from_str(
            css.as_ref(),
            self.url.url_extra_data(),
            origin,
            ServoArc::new(self.guard.wrap(MediaList::empty())),
            self.guard.clone(),
            Some(&StylesheetLoader {
                tx: self.tx.clone(),
                doc_id: self.id,
                net_provider: Arc::clone(&self.net_provider),
                shell_provider: Arc::clone(&self.shell_provider),
                abort_signal: self.abort_signal.clone(),
                import_depth: 0,
            }),
            None,
            QuirksMode::NoQuirks,
            AllowImportRules::Yes,
        );

        DocumentStyleSheet(ServoArc::new(data))
    }

    pub fn upsert_stylesheet_for_node(&mut self, node_id: NodeId) {
        let raw_styles = self.nodes[node_id].text_content();
        let sheet = self.make_stylesheet(raw_styles, Origin::Author);
        self.add_stylesheet_for_node(sheet, node_id);
    }

    pub fn add_stylesheet_for_node(&mut self, stylesheet: DocumentStyleSheet, node_id: NodeId) {
        let old = self.nodes_to_stylesheet.insert(node_id, stylesheet.clone());
        self.stylesheet_generation += 1;

        if let Some(old) = old {
            self.stylist.remove_stylesheet(old, &self.guard.read());
        }

        // Fetch @font-face fonts
        crate::net::fetch_font_face(
            &crate::net::FontFaceFetchCtx {
                tx: &self.tx,
                doc_id: self.id,
                node_id: Some(node_id),
                network_provider: &self.net_provider,
                shell_provider: &self.shell_provider,
                abort_signal: self.abort_signal.as_ref(),
            },
            &stylesheet.0,
            &self.guard.read(),
        );

        // Store data on element
        let element = self.nodes[node_id]
            .element_data_mut()
            .expect("stylesheet node must be an element");
        element.special_data = SpecialElementData::Stylesheet(stylesheet.clone());

        // TODO: Nodes could potentially get reused so ordering by node_id might be wrong.
        let insertion_point = self
            .nodes_to_stylesheet
            .range((Bound::Excluded(node_id), Bound::Unbounded))
            .next()
            .map(|(_, sheet)| sheet.clone())
            .or_else(|| self.constructed_sheets.first_in_stylist());

        if let Some(insertion_point) = insertion_point {
            self.stylist
                .insert_stylesheet_before(stylesheet, insertion_point, &self.guard.read());
        } else {
            self.stylist
                .append_stylesheet(stylesheet, &self.guard.read());
        }
    }

    pub fn handle_messages(&mut self) {
        let rx = self.rx.take().expect("document event receiver missing");

        while let Ok(msg) = rx.try_recv() {
            self.resolve_dirty = true;
            self.handle_message(msg);
        }

        self.rx = Some(rx);
    }

    pub(crate) fn handle_style_image_messages(&mut self) -> bool {
        let rx = self.rx.take().expect("document event receiver missing");
        let mut deferred = Vec::new();
        let mut handled_any = false;
        while let Ok(msg) = rx.try_recv() {
            if is_style_image(&msg) {
                self.resolve_dirty = true;
                self.handle_message(msg);
                handled_any = true;
            } else {
                deferred.push(msg);
            }
        }
        for msg in deferred {
            let _ = self.tx.send(msg);
        }
        self.rx = Some(rx);
        handled_any
    }

    pub fn handle_message(&mut self, msg: DocumentEvent) {
        match msg {
            DocumentEvent::ResourceLoad(resource) => self.load_resource(resource),
            DocumentEvent::NavigateIframe { node_id, url } => self.navigate_iframe(node_id, url),
        }
    }

    /// Whether the Document has pending requests for "critical" resources (that should block rendering)
    pub fn has_pending_critical_resources(&self) -> bool {
        !self.pending_critical_resources.is_empty()
    }

    pub fn load_resource(&mut self, res: ResourceLoadResponse) {
        self.pending_critical_resources.remove(&res.request_id);

        let resource = match res.result {
            Ok(resource) => resource,
            Err(err) => {
                if let Some(url) = res.resolved_url.as_ref() {
                    let waiting_nodes = self.pending_images.remove(url).unwrap_or_default();
                    #[cfg(feature = "tracing")]
                    tracing::warn!(
                        url = url.as_str(),
                        waiting_nodes = waiting_nodes.len(),
                        error = err.as_str(),
                        "Resource load failed"
                    );
                    #[cfg(not(feature = "tracing"))]
                    let _ = &err;
                    for (node_id, kind) in waiting_nodes {
                        if matches!(kind, ImageType::Image)
                            && let Some(node) = self.get_node_mut(node_id)
                            && let Some(element) = node.element_data_mut()
                            && let SpecialElementData::ImageFallback(fallback) =
                                &mut element.special_data
                        {
                            fallback.loading = false;
                            node.clear_layout_cache();
                            node.insert_damage(ALL_DAMAGE);
                        }
                    }
                } else {
                    #[cfg(feature = "tracing")]
                    tracing::warn!(error = err.as_str(), "Resource load failed (no url)");
                    #[cfg(not(feature = "tracing"))]
                    let _ = err;
                }
                return;
            }
        };

        match resource {
            Resource::Css(css) => {
                let node_id = res.node_id.expect("CSS resource must have a node_id");
                self.add_stylesheet_for_node(css, node_id);
            }
            Resource::ImportedCss(import_rule, sheet) => {
                let mut guard = self.guard.write();
                import_rule.write_with(&mut guard).stylesheet =
                    style::stylesheets::import_rule::ImportSheet::Sheet(sheet);
                drop(guard);
                self.stylist
                    .force_stylesheet_origins_dirty(style::stylesheets::OriginSet::all());
            }
            Resource::Image(_kind, width, height, image_data) => {
                // Create the ImageData and cache it
                let image = ImageData::Raster(RasterImageData::new(width, height, image_data));

                let Some(url) = res.resolved_url.as_ref() else {
                    return;
                };

                self.apply_loaded_image(url, &image);
            }
            #[cfg(feature = "svg")]
            Resource::Svg(_kind, svg) => {
                // Create the ImageData and cache it
                let image = ImageData::Svg(Box::new(svg));

                let Some(url) = res.resolved_url.as_ref() else {
                    return;
                };

                self.apply_loaded_image(url, &image);
            }
            Resource::DocumentSrc(html) => {
                let Some(node_id) = res.node_id else {
                    return;
                };
                self.apply_iframe_html(node_id, res.request_id, res.resolved_url, &html);
            }
            Resource::Font(bytes, overrides) => {
                self.register_loaded_font(bytes, &overrides);
            }
            Resource::None => {
                // Do nothing
            }
        }
    }

    fn register_loaded_font(
        &mut self,
        bytes: pageframe_traits::net::Bytes,
        overrides: &crate::net::FontFaceOverrides,
    ) {
        let font = Blob::new(Arc::new(bytes));

        // Build a `FontInfoOverride` from the `@font-face` descriptors
        // captured during stylesheet parsing. Without this, parley
        // reads the family name from the TTF's own metadata, which
        // means CSS `font-family: 'Avenir Book'` won't match a font
        // file that internally identifies as `Avenir 45 Book`.
        let weight_override = overrides.weight.map(parley::fontique::FontWeight::new);
        let info_override = parley::fontique::FontInfoOverride {
            family_name: overrides.family_name.as_deref(),
            weight: weight_override,
            style: overrides.style,
            ..Default::default()
        };

        // TODO: Investigate eliminating double-box
        let mut global_font_ctx = self.font_ctx.lock().expect("font_ctx mutex poisoned");
        #[cfg(feature = "parallel-construct")]
        {
            global_font_ctx
                .collection
                .register_fonts(font.clone(), Some(info_override));
            rayon::broadcast(|_ctx| {
                let mut font_ctx = self
                    .thread_font_contexts
                    .get_or(|| RefCell::new(Box::new(global_font_ctx.clone())))
                    .borrow_mut();
                font_ctx
                    .collection
                    .register_fonts(font.clone(), Some(info_override));
            });
        }
        #[cfg(not(feature = "parallel-construct"))]
        {
            global_font_ctx
                .collection
                .register_fonts(font, Some(info_override));
        }
        self.font_metrics_cache.bump_generation();
        drop(global_font_ctx);

        // TODO: see if we can only invalidate if resolved fonts may have changed
        self.invalidate_inline_contexts();
        self.bump_global_paint_epoch();
    }

    /// Cache a loaded image and apply it to all nodes waiting on it
    /// (`<img>` elements, `background-image` layers and `mask-image` layers).
    fn apply_loaded_image(&mut self, url: &str, image: &ImageData) {
        // Get all nodes waiting for this image
        let waiting_nodes = self.pending_images.remove(url).unwrap_or_default();

        #[cfg(feature = "tracing")]
        tracing::info!(
            "Image {url} loaded, applying to {} nodes",
            waiting_nodes.len()
        );

        // Cache the image
        self.image_cache.insert(url.to_string(), image.clone());

        // Apply to all waiting nodes
        for (node_id, image_type) in waiting_nodes {
            let Some(node) = self.get_node_mut(node_id) else {
                continue;
            };

            match image_type {
                ImageType::Image => {
                    let element = node
                        .element_data_mut()
                        .expect("image node must be an element");
                    #[cfg(feature = "custom-widget")]
                    if element.custom_widget_data().is_some() {
                        continue;
                    }
                    element.special_data = SpecialElementData::Image(Box::new(image.clone()));

                    // Clear layout cache
                    node.clear_layout_cache();
                    node.insert_damage(ALL_DAMAGE);
                }
                ImageType::Background(idx) | ImageType::Mask(idx) | ImageType::Border(idx) => {
                    let layer_image = node.element_data_mut().and_then(|el| {
                        let images = match image_type {
                            ImageType::Background(_) => el.try_background_images_mut(),
                            ImageType::Mask(_) => el.try_mask_images_mut(),
                            ImageType::Border(_) => el.try_border_images_mut(),
                            ImageType::Image => unreachable!(),
                        }?;
                        images.get_mut(idx)
                    });
                    if let Some(Some(layer_image)) = layer_image {
                        layer_image.status = Status::Ok;
                        layer_image.image = image.clone();
                    }
                }
            }
            self.invalidate_paint_epochs_for_node(node_id);
        }
    }

    /// Snapshot the node's pre-mutation state (element state and attributes) ahead of
    /// an attribute mutation, so that the next style traversal can diff selector matches
    /// then-vs-now and invalidate the affected elements. `attr` is the attribute about to
    /// change; it is recorded as changed even if the element does not have it yet.
    pub fn snapshot_node(&mut self, node_id: NodeId, attr: &LocalName) {
        self.snapshot_node_impl(node_id, Some(attr));
    }

    /// Snapshot only the node's pre-change [`ElementState`] ahead of a state change
    /// (hover/focus/active/etc). Cheaper than [`Self::snapshot_node`] as it does not
    /// copy attributes or trigger attribute/class/id invalidation work.
    pub fn snapshot_node_state_only(&mut self, node_id: NodeId) {
        self.snapshot_node_impl(node_id, None);
    }

    fn snapshot_node_impl(&mut self, node_id: NodeId, changed_attr: Option<&LocalName>) {
        let node = &mut self.nodes[node_id];

        // Do not snapshot nodes that have never been styled. A snapshot records an element's
        // pre-mutation state so a restyle can diff selector matches then-vs-now. An element
        // that has never been styled has no "then" to diff against. Snapshotting it anyway
        // makes Stylo's invalidation unwrap its (absent) primary style and panic.
        let has_been_styled = node.primary_styles().is_some();
        if !has_been_styled {
            return;
        }

        let opaque_node_id = TNode::opaque(&&*node);
        node.set_has_snapshot(true);
        node.snapshot_handled()
            .store(false, std::sync::atomic::Ordering::SeqCst);

        // A snapshot records the element's state/attributes as they were *before the first
        // mutation* since the last style flush (matching Gecko's ServoElementSnapshot
        // semantics): state is captured at most once, and attributes are captured at most
        // once, but a state-only snapshot is upgraded to also capture attributes if an
        // attribute mutation follows.
        let needs_attrs = changed_attr.is_some()
            && self
                .snapshots
                .get_mut(&opaque_node_id)
                .is_none_or(|snapshot| snapshot.attrs.is_none());

        let (id_changed, class_changed, other_attributes_changed) = match changed_attr {
            Some(attr) if *attr == local_name!("id") => (true, false, false),
            Some(attr) if *attr == local_name!("class") => (false, true, false),
            Some(_) => (false, false, true),
            None => (false, false, false),
        };

        let (attrs, changed_attrs) = if needs_attrs {
            let node = &self.nodes[node_id];
            let attrs: Option<Vec<_>> = node.attrs().map(|attrs| {
                attrs
                    .iter()
                    .map(|attr| {
                        let ident = AttrIdentifier {
                            local_name: GenericAtomIdent(attr.name.local.clone()),
                            name: GenericAtomIdent(attr.name.local.clone()),
                            namespace: GenericAtomIdent(attr.name.ns.clone()),
                            prefix: None,
                        };

                        let value = if attr.name.local == local_name!("id") {
                            AttrValue::Atom(Atom::from(&*attr.value))
                        } else if attr.name.local == local_name!("class") {
                            let classes = attr
                                .value
                                .split_ascii_whitespace()
                                .map(Atom::from)
                                .collect();
                            AttrValue::TokenList(OnceLock::from(attr.value.clone()), classes)
                        } else {
                            AttrValue::String(attr.value.clone())
                        };

                        (ident, value)
                    })
                    .collect()
            });

            let changed_attrs =
                changed_attr.map_or_default(|attr| vec![GenericAtomIdent(attr.clone())]);

            (attrs, changed_attrs)
        } else {
            (None, Vec::new())
        };

        if let Some(snapshot) = self.snapshots.get_mut(&opaque_node_id) {
            // The existing snapshot's state is preserved: it records the state before
            // the *first* change since the last style flush.
            if needs_attrs {
                snapshot.attrs = attrs;
                snapshot.changed_attrs = changed_attrs;
            } else if let Some(attr) = changed_attr
                && !snapshot.changed_attrs.iter().any(|name| name.0 == *attr)
            {
                snapshot.changed_attrs.push(GenericAtomIdent(attr.clone()));
            }
            snapshot.id_changed |= id_changed;
            snapshot.class_changed |= class_changed;
            snapshot.other_attributes_changed |= other_attributes_changed;
        } else {
            self.snapshots.insert(
                opaque_node_id,
                ServoElementSnapshot {
                    state: Some(*self.nodes[node_id].element_state()),
                    attrs,
                    changed_attrs,
                    class_changed,
                    id_changed,
                    other_attributes_changed,
                },
            );
        }
    }

    /// Returns whether any style rule depends on any of the given [`ElementState`] bits.
    /// If not, changing those bits cannot affect styling and snapshotting can be skipped.
    pub fn style_depends_on_state(&self, state: ElementState) -> bool {
        self.stylist.iter_origins().any(|(data, _)| {
            data.has_state_dependency(state) || data.has_nth_of_state_dependency(state)
        })
    }

    /// Apply a state change (hover/focus/active/etc affecting the given [`ElementState`]
    /// bits) to a node, taking a state-only snapshot beforehand if any style rule
    /// depends on those bits.
    pub fn snapshot_node_and(
        &mut self,
        node_id: NodeId,
        state: ElementState,
        cb: impl FnOnce(&mut Node),
    ) {
        if self.style_depends_on_state(state) {
            self.snapshot_node_state_only(node_id);
            self.restyle_siblings_for_nth_of_state(node_id, state);
        }
        cb(&mut self.nodes[node_id]);
    }

    // Takes (x, y) co-ordinates (relative to the )
    pub fn hit(&self, pos_x: f32, pos_y: f32) -> Option<HitResult> {
        self.date_popup_hit(pos_x, pos_y)
            .or_else(|| self.select_popup_hit(pos_x, pos_y))
            .or_else(|| self.hit_with_control(pos_x, pos_y).0)
    }

    /// The topmost element at viewport coordinates (x, y), or `None` if the point
    /// is outside the viewport. Anonymous boxes and text nodes are resolved to
    /// their nearest element; a point over the background hits the root element.
    ///
    /// This implements the hit-testing semantics of `document.elementFromPoint()`.
    /// Hit testing consults layout, so [`resolve`](Self::resolve) should be called
    /// before this method to ensure layout is up to date.
    pub fn element_from_point(&self, pos_x: f32, pos_y: f32) -> Option<NodeId> {
        let viewport = self.viewport();
        let scale = f64::from(viewport.scale());
        let (viewport_width, viewport_height) = (
            f64::from(viewport.window_size.0) / scale,
            f64::from(viewport.window_size.1) / scale,
        );
        if pos_x < 0.0
            || pos_y < 0.0
            || f64::from(pos_x) > viewport_width
            || f64::from(pos_y) > viewport_height
        {
            return None;
        }

        let scroll = self.viewport_scroll();
        let doc_x = pos_x + scroll.x.to_f32().unwrap_or(0.0);
        let doc_y = pos_y + scroll.y.to_f32().unwrap_or(0.0);
        let Some(hit) = self.hit_with_control(doc_x, doc_y).0 else {
            // The point is within the viewport but over no box: the root element
            // (which covers the viewport in an HTML document) is the hit target
            return self.try_root_element().map(|root| root.id);
        };

        // Resolve anonymous boxes / pseudo-elements, then text nodes, to elements
        let mut node_id = self.nearest_non_anonymous_ancestor(hit.node_id)?;
        loop {
            let node = self.get_node(node_id)?;
            if node.is_element() {
                return Some(node_id);
            }
            node_id = node.parent?;
        }
    }

    /// All elements at viewport coordinates (x, y), from topmost to bottommost,
    /// as for `document.elementsFromPoint()`.
    ///
    /// The spec's paint-order list is approximated with the hit element followed
    /// by its ancestor elements (which is correct for non-overlapping content).
    /// As with [`element_from_point`](Self::element_from_point), layout should be
    /// resolved before calling this method.
    pub fn elements_from_point(&self, pos_x: f32, pos_y: f32) -> Vec<NodeId> {
        let mut element_ids = Vec::new();
        let mut current = self.element_from_point(pos_x, pos_y);
        while let Some(node_id) = current {
            element_ids.push(node_id);
            current = self
                .get_node(node_id)
                .and_then(|node| node.parent)
                .filter(|parent_id| self.get_node(*parent_id).is_some_and(Node::is_element));
        }
        element_ids
    }

    /// Walk up the tree to the nearest DOM node whose id is stable across
    /// box-tree reconstruction. Hover, active and focus ids are stored in this
    /// form.
    ///
    /// Layout-generated nodes (anonymous blocks and `::before`/`::after`
    /// pseudo-elements, both stored as anonymous blocks) get new ids on every
    /// reconstruction, so we skip any anonymous node *and* a non-anonymous node
    /// whose parent is anonymous (the pseudo's text content). The first
    /// non-anonymous node with a non-anonymous parent is a real DOM node; the
    /// root element's `Document` parent guarantees termination.
    ///
    /// Returns `None` if `node_id` (or an ancestor) no longer exists.
    pub fn nearest_non_anonymous_ancestor(&self, node_id: NodeId) -> Option<NodeId> {
        // Recurse up the tree keeping a window of the current node and its
        // parent, advancing one step per iteration so each node is looked up
        // exactly once.
        let mut node = self.get_node(node_id)?;
        loop {
            let parent = match node.parent {
                Some(parent_id) => self.get_node(parent_id)?,
                None => return Some(node.id),
            };
            if !node.is_anonymous() && !parent.is_anonymous() {
                return Some(node.id);
            }
            node = parent;
        }
    }

    pub fn focus_next_node(&mut self) -> Option<NodeId> {
        let focussed_node_id = self.get_focussed_node_id()?;
        let id = self.next_node(&self.nodes[focussed_node_id], |node| {
            self.is_sequentially_focusable(node)
        })?;
        self.set_focus_to(id);
        Some(id)
    }

    /// Move focus to the previous focussable node in the document
    pub fn focus_prev_node(&mut self) -> Option<NodeId> {
        let focussed_node_id = self.get_focussed_node_id()?;
        let id = self.prev_node(&self.nodes[focussed_node_id], |node| {
            self.is_sequentially_focusable(node)
        })?;
        self.set_focus_to(id);
        Some(id)
    }

    /// Clear the focussed node
    pub fn clear_focus(&mut self) {
        if let Some(id) = self.focus_node_id {
            let shell_provider = Arc::clone(&self.shell_provider);
            self.snapshot_node_and(
                id,
                ElementState::FOCUS | ElementState::FOCUSRING | ElementState::OPEN,
                |node| {
                    node.blur(shell_provider);
                },
            );
            for &ancestor in &self.node_element_ancestors(id) {
                self.snapshot_node_and(ancestor, ElementState::FOCUS_WITHIN, |node| {
                    node.remove_focus_within();
                });
            }
            self.space_key_target = None;
            self.focus_node_id = None;
            if self.select_popup.take().is_some() {
                self.bump_global_paint_epoch();
            }
            self.invalidate_paint_epochs_for_node(id);
            self.shell_provider.request_redraw();
        }
    }

    pub fn set_mousedown_node_id(&mut self, node_id: Option<NodeId>) {
        self.mousedown_node_id = node_id.and_then(|id| self.nearest_non_anonymous_ancestor(id));
    }
    pub fn set_focus_to(&mut self, focus_node_id: NodeId) -> bool {
        self.move_focus(focus_node_id, FocusRing::Shown)
    }

    pub fn set_focus_from_pointer(&mut self, focus_node_id: NodeId) -> bool {
        let takes_text = self
            .nearest_non_anonymous_ancestor(focus_node_id)
            .and_then(|id| self.nodes[id].element_data())
            .is_some_and(|element| {
                element.text_input_data().is_some()
                    || element.element_state.contains(ElementState::READWRITE)
            });
        let ring = if takes_text {
            FocusRing::Shown
        } else {
            FocusRing::Hidden
        };
        self.move_focus(focus_node_id, ring)
    }

    pub(crate) fn show_focus_ring(&mut self) {
        let Some(focus_node_id) = self.focus_node_id else {
            return;
        };
        let hidden = self.nodes[focus_node_id]
            .element_data()
            .is_some_and(|element| !element.element_state.contains(ElementState::FOCUSRING));
        if !hidden {
            return;
        }
        self.snapshot_node_and(focus_node_id, ElementState::FOCUSRING, |node| {
            if let Some(element) = node.element_data_mut() {
                element.element_state.insert(ElementState::FOCUSRING);
            }
            node.mark_ancestors_dirty();
        });
        self.invalidate_paint_epochs_for_node(focus_node_id);
        self.shell_provider.request_redraw();
    }

    fn move_focus(&mut self, focus_node_id: NodeId, ring: FocusRing) -> bool {
        let Some(focus_node_id) = self.nearest_non_anonymous_ancestor(focus_node_id) else {
            return false;
        };
        if Some(focus_node_id) == self.focus_node_id || self.is_inert(focus_node_id) {
            return false;
        }
        // A node that is not in the document cannot be focused
        if !self.nodes[focus_node_id].flags.is_in_document() {
            return false;
        }

        #[cfg(feature = "tracing")]
        tracing::info!("Focussed node {focus_node_id}");

        let shell_provider = Arc::clone(&self.shell_provider);

        // Remove focus from the old node
        if let Some(id) = self.focus_node_id {
            self.snapshot_node_and(
                id,
                ElementState::FOCUS | ElementState::FOCUSRING | ElementState::OPEN,
                |node| {
                    node.blur(Arc::clone(&shell_provider));
                },
            );
        }

        // Focus the new node
        self.snapshot_node_and(
            focus_node_id,
            ElementState::FOCUS | ElementState::FOCUSRING,
            |node| {
                node.focus(shell_provider);
                if ring == FocusRing::Hidden
                    && let Some(element) = node.element_data_mut()
                {
                    element.element_state.remove(ElementState::FOCUSRING);
                }
            },
        );

        // Update :focus-within on the ancestor chains (shared prefix stays)
        let old_node_path = self.maybe_node_element_ancestors(self.focus_node_id);
        let new_node_path = self.node_element_ancestors(focus_node_id);
        let same_count = old_node_path
            .iter()
            .zip(&new_node_path)
            .take_while(|(old, new)| old == new)
            .count();
        for &id in old_node_path.iter().skip(same_count) {
            self.snapshot_node_and(id, ElementState::FOCUS_WITHIN, |node| {
                node.remove_focus_within();
            });
        }
        for &id in new_node_path.iter().skip(same_count) {
            self.snapshot_node_and(id, ElementState::FOCUS_WITHIN, |node| {
                node.add_focus_within();
            });
        }

        if let Some(old_focus_id) = self.focus_node_id {
            self.invalidate_paint_epochs_for_node(old_focus_id);
        }
        self.invalidate_paint_epochs_for_node(focus_node_id);
        self.space_key_target = None;
        self.focus_node_id = Some(focus_node_id);
        if self
            .select_popup
            .take_if(|popup| !popup.is_for(focus_node_id))
            .is_some()
        {
            self.bump_global_paint_epoch();
        }

        // The focus is styled (:focus, :focus-visible, :focus-within), so
        // moving it changes what is on screen. Nothing else asks for the
        // frame: a keyboard focus change touches no layout and no content.
        self.shell_provider.request_redraw();

        true
    }

    pub fn active_node(&mut self) -> bool {
        let Some(hover_node_id) = self.get_hover_node_id() else {
            return false;
        };

        if let Some(active_node_id) = self.active_node_id {
            if active_node_id == hover_node_id {
                return true;
            }
            self.unactive_node();
        }

        // hover_node_id is canonicalized when stored.
        debug_assert!(
            self.get_node(hover_node_id)
                .is_some_and(|node| !node.is_anonymous()),
            "interaction state must reference DOM nodes, not layout-generated nodes"
        );
        let active_node_id = Some(hover_node_id);

        let node_path = self.maybe_node_element_ancestors(active_node_id);
        for &id in &node_path {
            self.snapshot_node_and(id, ElementState::ACTIVE, Node::active);
        }

        self.active_node_id = active_node_id;

        true
    }

    pub fn unactive_node(&mut self) -> bool {
        let Some(active_node_id) = self.active_node_id.take() else {
            return false;
        };

        let node_path = self.maybe_node_element_ancestors(Some(active_node_id));
        for &id in &node_path {
            self.snapshot_node_and(id, ElementState::ACTIVE, Node::unactive);
        }

        true
    }

    /// The scrollbar thumb currently under the pointer, if any.
    pub fn hovered_scrollbar(&self) -> Option<crate::node::ScrollbarRef> {
        self.hovered_scrollbar
    }

    /// The scrollbar thumb currently being dragged, if any.
    pub fn scrollbar_drag_target(&self) -> Option<crate::node::ScrollbarRef> {
        match &self.drag_mode {
            DragMode::ScrollbarDrag(state) => Some(state.scrollbar),
            _ => None,
        }
    }

    /// The current opacity of `node_id`'s overlay scrollbars. They show at
    /// full opacity on scroll and fade out after a delay (Chromium's overlay
    /// timings); the pointer resting on a thumb, or dragging it, holds them
    /// visible.
    pub fn scrollbar_opacity(&self, node_id: NodeId) -> f32 {
        let interacting = |scrollbar: &crate::node::ScrollbarRef| scrollbar.node_id == node_id;
        if self.hovered_scrollbar.as_ref().is_some_and(interacting)
            || self
                .scrollbar_drag_target()
                .as_ref()
                .is_some_and(interacting)
        {
            return 1.0;
        }
        self.scrollbar_activity.get(&node_id).map_or(0.0, |last| {
            crate::node::scrollbar::opacity_at(last.elapsed())
        })
    }

    /// Show `node_id`'s overlay scrollbars at full opacity and restart their
    /// fade-out delay.
    pub(crate) fn show_scrollbars(&mut self, node_id: NodeId) {
        if cfg!(feature = "scrollbars") {
            self.scrollbar_activity.insert(node_id, Instant::now());
            self.invalidate_paint_epochs_for_node(node_id);
        }
    }

    /// Whether any overlay scrollbars are awaiting or animating their
    /// fade-out (so frames must keep rendering until they finish).
    fn scrollbars_animating(&self) -> bool {
        use crate::node::scrollbar::{FADE_DELAY, FADE_DURATION};
        self.scrollbar_activity
            .values()
            .any(|last| last.elapsed() < FADE_DELAY + FADE_DURATION)
    }

    pub(crate) fn hit_with_control(
        &self,
        pos_x: f32,
        pos_y: f32,
    ) -> (Option<HitResult>, Option<crate::node::OverflowControl>) {
        if TDocument::as_node(&self.root_node())
            .first_element_child()
            .is_none()
        {
            #[cfg(feature = "tracing")]
            tracing::warn!("No DOM - not resolving hit test");
            return (None, None);
        }
        let mut control = None;
        if self.active_modal().is_some() {
            let hit = self.hit_active_modal(pos_x, pos_y, &mut control);
            return (hit, control);
        }
        let hit =
            self.root_element()
                .hit_inner(pos_x, pos_y, self.viewport().scale_f64(), &mut control);
        (hit, control)
    }

    pub fn set_hover_to(&mut self, pos_x: f32, pos_y: f32) -> bool {
        // Record the pointer position in client (unscrolled) coordinates so
        // that `refresh_hover` can re-resolve hover state after layout or
        // scroll changes.
        let scroll = self.viewport_scroll();
        self.last_client_pointer_position = Some(taffy::Point {
            x: pos_x - scroll.x.to_f32().unwrap_or(0.0),
            y: pos_y - scroll.y.to_f32().unwrap_or(0.0),
        });

        let (hit, control) = match self
            .date_popup_hit(pos_x, pos_y)
            .or_else(|| self.select_popup_hit(pos_x, pos_y))
        {
            Some(hit) => (Some(hit), None),
            None => self.hit_with_control(pos_x, pos_y),
        };
        let prev_hovered_resizer = self.hovered_resizer;
        self.hovered_resizer = control.and_then(crate::node::OverflowControl::resizer);
        let hovered_scrollbar = control.and_then(crate::node::OverflowControl::scrollbar);
        // A faded-out thumb is not interactive: pointer moves never fade
        // overlay scrollbars back in (only scrolling shows them).
        let hovered_scrollbar =
            hovered_scrollbar.filter(|scrollbar| self.scrollbar_opacity(scrollbar.node_id) > 0.0);
        // Scrollbar-thumb hover is part of hover state: track it here so a
        // pointer crossing a thumb restyles it even when the hit node (the
        // content under the overlay thumb) is unchanged.
        let scrollbar_changed = hovered_scrollbar != self.hovered_scrollbar;
        if scrollbar_changed {
            // Entering a thumb restores full opacity mid-fade; leaving one
            // restarts the fade-out delay.
            for scrollbar in [self.hovered_scrollbar, hovered_scrollbar]
                .into_iter()
                .flatten()
            {
                self.show_scrollbars(scrollbar.node_id);
            }
        }
        if prev_hovered_resizer != self.hovered_resizer {
            for resizer_id in [prev_hovered_resizer, self.hovered_resizer]
                .into_iter()
                .flatten()
            {
                self.invalidate_paint_epochs_for_node(resizer_id);
            }
        }
        self.hovered_scrollbar = hovered_scrollbar;

        // Store both the precise layout node that was hit (transient: used for
        // cursor/style queries) and its canonical DOM target (persistent: must
        // not reference layout-generated nodes, whose ids die on box-tree
        // reconstruction).
        let hit_node_id = hit.map(|hit| hit.node_id);
        let hover_node_id = hit_node_id.and_then(|id| self.nearest_non_anonymous_ancestor(id));
        let new_is_text = hit.is_some_and(|hit| hit.is_text);

        self.hover_hit_node_id = hit_node_id;
        self.hover_node_is_text = new_is_text;

        // Return early if the new node is the same as the already-hovered node
        if hover_node_id == self.hover_node_id {
            return scrollbar_changed;
        }

        let old_node_path = self.maybe_node_element_ancestors(self.hover_node_id);
        let new_node_path = self.maybe_node_element_ancestors(hover_node_id);
        let same_count = old_node_path
            .iter()
            .zip(&new_node_path)
            .take_while(|(old, new)| old == new)
            .count();
        for &id in old_node_path.iter().skip(same_count) {
            self.snapshot_node_and(id, ElementState::HOVER, Node::unhover);
        }
        for &id in new_node_path.iter().skip(same_count) {
            self.snapshot_node_and(id, ElementState::HOVER, Node::hover);
        }

        self.hover_node_id = hover_node_id;

        // Request redraw
        self.shell_provider.request_redraw();

        true
    }

    pub fn clear_hover(&mut self) -> bool {
        // The pointer is no longer over the document, so stop re-resolving
        // hover state against it.
        self.last_client_pointer_position = None;
        self.hover_hit_node_id = None;

        let Some(hover_node_id) = self.hover_node_id else {
            return false;
        };

        let old_node_path = self.maybe_node_element_ancestors(Some(hover_node_id));
        for &id in &old_node_path {
            self.snapshot_node_and(id, ElementState::HOVER, Node::unhover);
        }

        self.hover_node_id = None;
        self.hover_node_is_text = false;

        // Request redraw
        self.shell_provider.request_redraw();

        true
    }

    /// Re-resolve hover state against the current layout using the last known
    /// pointer position.
    ///
    /// TODO: synthesizing pointerenter/pointerleave DOM events for
    /// hover changes caused by layout shifts.
    pub fn refresh_hover(&mut self) -> bool {
        let Some(pos) = self.last_client_pointer_position else {
            return false;
        };
        let scroll = self.viewport_scroll();
        let doc_x = pos.x + scroll.x.to_f32().unwrap_or(0.0);
        let doc_y = pos.y + scroll.y.to_f32().unwrap_or(0.0);
        let prev_hover = self.hover_state();
        let changed = self.set_hover_to(doc_x, doc_y);
        if self.hover_state() != prev_hover {
            self.update_cursor();
        }
        changed
    }

    pub(crate) fn hover_state(&self) -> (Option<NodeId>, Option<NodeId>, bool, Option<NodeId>) {
        (
            self.hover_node_id,
            self.hover_hit_node_id,
            self.hover_node_is_text,
            self.hovered_resizer,
        )
    }

    fn resize_cursor(&self, node_id: NodeId) -> Option<CursorIcon> {
        use style::values::computed::Resize;
        let node = self.nodes.get(node_id)?;
        match node.resize() {
            Resize::Vertical => Some(CursorIcon::NsResize),
            Resize::Horizontal => Some(CursorIcon::EwResize),
            Resize::Both if node.resizer_on_left() => Some(CursorIcon::SwResize),
            Resize::Both => Some(CursorIcon::SeResize),
            Resize::None => None,
        }
    }

    /// Send the current cursor to the shell.
    ///
    /// Hover updates don't send the cursor themselves: the cursor of a node hosting a
    /// sub-document is only known once the sub-document has handled the event.
    pub(crate) fn update_cursor(&self) {
        self.shell_provider.set_cursor(self.get_cursor());
    }

    pub fn get_hover_node_id(&self) -> Option<NodeId> {
        self.hover_node_id
    }

    pub fn get_mousedown_node_id(&self) -> Option<NodeId> {
        self.mousedown_node_id
    }

    pub fn set_viewport(&mut self, viewport: Viewport) {
        let changes = DeviceChanges::from_viewports(&self.viewport, &viewport);
        self.viewport = viewport;
        self.queue_device_changes(changes);
    }

    /// Returns the current CSS media type used to evaluate `@media` rules.
    pub fn media_type(&self) -> &MediaType {
        &self.media_type
    }

    /// Sets the CSS media type used to evaluate `@media` rules (e.g. `screen` or `print`)
    /// and queues a stylist device rebuild so updated rules apply on the next restyle.
    pub fn set_media_type(&mut self, media_type: MediaType) {
        if self.media_type == media_type {
            return;
        }
        self.media_type = media_type;
        self.queue_device_changes(DeviceChanges::MEDIA_TYPE);
    }

    pub fn viewport(&self) -> &Viewport {
        &self.viewport
    }

    pub fn viewport_mut(&mut self) -> ViewportMut<'_> {
        ViewportMut::new(self)
    }

    pub fn zoom_by(&mut self, increment: f32) {
        *self.viewport_mut().zoom_mut() += increment;
    }

    pub fn zoom_to(&mut self, zoom: f32) {
        *self.viewport_mut().zoom_mut() = zoom;
    }

    pub fn get_viewport(&self) -> Viewport {
        self.viewport.clone()
    }

    /// Returns whether incremental layout is currently enabled for this document.
    ///
    /// Both modes run the same style → damage → box construction → layout
    /// pipeline. In incremental mode only nodes carrying `RestyleDamage` (from
    /// mutations or restyles) are reconstructed and have their layout caches
    /// cleared; in non-incremental mode every node is marked damaged at the
    /// start of each `resolve`, so everything is rebuilt each frame.
    pub fn incremental_layout(&self) -> bool {
        self.incremental_layout
    }

    /// Enables or disables incremental layout for this document.
    ///
    /// Disabling it does not switch to a separate code path: all nodes are
    /// simply treated as damaged on every `resolve` (see [`Self::incremental_layout`]).
    pub fn set_incremental_layout(&mut self, enabled: bool) {
        self.incremental_layout = enabled;
    }

    pub fn devtools(&self) -> &DevtoolSettings {
        &self.devtool_settings
    }

    pub fn devtools_mut(&mut self) -> &mut DevtoolSettings {
        self.bump_global_paint_epoch();
        &mut self.devtool_settings
    }

    pub fn subdoc(&self, node_id: NodeId) -> Option<&dyn Document> {
        self.get_node(node_id)
            .and_then(|node| node.element_data())
            .and_then(|el| el.sub_doc_data())
    }

    pub fn subdoc_mut(&mut self, node_id: NodeId) -> Option<&mut dyn Document> {
        self.get_node_mut(node_id)
            .and_then(|node| node.element_data_mut())
            .and_then(|el| el.sub_doc_data_mut())
    }

    pub fn is_animating(&self) -> bool {
        #[cfg(feature = "custom-widget")]
        let custom_widget_is_animating = self.custom_widget_nodes.iter().any(|&node_id| {
            self.nodes[node_id]
                .element_data()
                .and_then(|el| el.custom_widget_data())
                .is_some_and(|data| data.widget.requires_redraw())
        });
        #[cfg(not(feature = "custom-widget"))]
        let custom_widget_is_animating = false;

        self.has_canvas
            || self.canvas_dirty
            || self.has_active_animations
            || self.subdoc_is_animating
            || custom_widget_is_animating
            || (self.scroll_animation != ScrollAnimationState::None)
            || self.scrollbars_animating()
    }

    /// Record pending [`DeviceChanges`] and request a redraw so that they are
    /// flushed (via [`Self::flush_pending_device_changes`]) on the next resolve.
    pub(crate) fn queue_device_changes(&mut self, changes: DeviceChanges) {
        if changes.is_empty() {
            return;
        }
        self.pending_device_changes |= changes;
        self.shell_provider.request_redraw();
    }

    /// Apply any pending device changes to the stylist, coalescing all changes
    /// since the last flush into a single device rebuild.
    pub(crate) fn flush_pending_device_changes(&mut self) {
        let changes = std::mem::take(&mut self.pending_device_changes);
        if changes.is_empty() {
            return;
        }

        self.set_stylist_device(make_device(
            &self.viewport,
            self.media_type.clone(),
            Arc::clone(&self.font_ctx),
            Arc::clone(&self.font_metrics_cache),
        ));
        self.clamp_viewport_scroll();
        self.nodes.set_device_scale(self.viewport.scale());
        self.nodes
            .set_viewport_size(viewport_css_size(&self.viewport));

        // Text is shaped at a specific scale factor, so cached inline layouts
        // must be invalidated when the scale changes.
        if changes.contains(DeviceChanges::SCALE) {
            self.invalidate_inline_contexts();
            for (_, node) in self.nodes.iter_mut() {
                node.insert_damage(
                    style::selector_parser::RestyleDamage::RECALCULATE_OVERFLOW | ONLY_RELAYOUT,
                );
            }
        }

        // Color-scheme changes affect values that are resolved at cascade time
        // (`light-dark()`, system colors) without necessarily flipping any
        // media query result, so conservatively recascade the whole tree.
        if changes.intersects(DeviceChanges::COLOR_SCHEME | DeviceChanges::SCALE)
            && let Some(root_id) = self.try_root_element().map(|el| el.id)
        {
            self.nodes[root_id].set_restyle_hint(RestyleHint::recascade_subtree());
        }
    }

    /// Update the device and reset the stylist to process the new size
    pub fn set_stylist_device(&mut self, device: Device) {
        // Seed the new device with the root element's current style and font-relative
        // unit state (used to resolve rem/rlh/rex/rch/rcap/ric units). Stylo only
        // updates this state when the root element's style *changes* during a restyle,
        // so a freshly-built device would otherwise resolve these units against the
        // default font-size (16px) until the root's font-size next changes.
        let root_styles = self
            .try_root_element()
            .and_then(|root| root.primary_styles());
        if let Some(root_style) = root_styles.as_deref() {
            device.set_root_style(root_style);

            let font = root_style.get_font();
            let font_size = font.slow_clone_font_size().computed_size();
            device.set_root_font_size(root_style.effective_zoom.unzoom(font_size.px()));

            let line_height = device
                .calc_line_height(font, root_style.writing_mode, None)
                .0;
            device.set_root_line_height(root_style.effective_zoom.unzoom(line_height.px()));
        }
        drop(root_styles);

        let old_device = self.stylist.device();
        let viewport_size_changed = old_device.au_viewport_size() != device.au_viewport_size();
        let styles_use_viewport_units = old_device.used_viewport_size();

        let origins = {
            let guard = &self.guard;
            let guards = StylesheetGuards {
                author: &guard.read(),
                ua_or_user: &guard.read(),
            };
            self.stylist.set_device(device, &guards)
        };

        // Only fully invalidate element styles when the media query results of
        // some origin actually changed. `force_stylesheet_origins_dirty` fully
        // invalidates styles even when `origins` is empty, which would force a
        // full restyle on every viewport resize.
        if !origins.is_empty() {
            self.stylist.force_stylesheet_origins_dirty(origins);
        }

        // Styles that resolve viewport units (vw/vh/etc) still need recomputing
        // when the viewport size changes, even if no media query results
        // changed. Invalidate just the elements whose styles use viewport
        // units (tracked via per-element computed value flags).
        if viewport_size_changed && styles_use_viewport_units {
            if self
                .stylist
                .get_custom_property_initial_values_flags()
                .intersects(ComputedValueFlags::USES_VIEWPORT_UNITS)
            {
                self.stylist.rebuild_initial_values_for_custom_properties();
            }
            if let Some(root) = self.try_root_element() {
                style::invalidation::viewport_units::invalidate(root);
            }
        }
    }

    pub fn stylist_device(&mut self) -> &Device {
        self.flush_pending_device_changes();
        self.stylist.device()
    }

    pub fn get_cursor(&self) -> Option<CursorIcon> {
        let resizer = match &self.drag_mode {
            DragMode::Resize(state) => Some(state.node_id),
            _ => self.hovered_resizer,
        };
        if let Some(cursor) = resizer.and_then(|node_id| self.resize_cursor(node_id)) {
            return Some(cursor);
        }
        // Prefer the precise hit node: `cursor` and `user-select` may be set on
        // a pseudo-element or resolved on an anonymous box, and text hits carry
        // is_text via the hit node. Fall back to the canonical hover node if
        // the hit node has been removed (it is transient across resolves), and
        // to the default cursor if the pointer is over no box.
        let Some(node_id) = self
            .hover_hit_node_id
            .filter(|&id| self.nodes.contains_key(id))
            .or(self.get_hover_node_id())
        else {
            return Some(CursorIcon::Default);
        };
        let node = &self.nodes[node_id];

        if let Some(subdoc) = node.subdoc().map(|doc| doc.inner())
            && subdoc.get_hover_node_id().is_some()
        {
            return subdoc.get_cursor();
        }

        let style = node.primary_styles()?;
        let user_select = style.clone_user_select();
        let keyword = style.get_cursor().keyword;

        // Return cursor from style if it is non-auto
        if keyword != CursorKind::Auto {
            return stylo_to_cursor_icon(keyword);
        }

        // Return text cursor for text inputs
        if node
            .element_data()
            .is_some_and(|el| el.text_input_data().is_some())
        {
            return Some(CursorIcon::Text);
        }

        // Use "pointer" cursor if any ancestor is a link. Walk DOM parents: an atomic
        // inline's layout parent is its inline root, which skips the inline elements
        // (such as `<a>`) between them.
        let mut maybe_node = Some(node);
        while let Some(node) = maybe_node {
            if node.is_link() {
                return Some(CursorIcon::Pointer);
            }

            maybe_node = node.parent.map(|node_id| node.with(node_id));
        }

        // Return text cursor for text nodes
        if self.hover_node_is_text {
            return Some(match user_select {
                UserSelect::Text | UserSelect::All | UserSelect::Auto | UserSelect::Contain => {
                    CursorIcon::Text
                }
                UserSelect::None => CursorIcon::Default,
            });
        }

        // Else fallback to default cursor
        Some(CursorIcon::Default)
    }

    pub fn viewport_scroll(&self) -> crate::Point<f64> {
        self.nodes.viewport_scroll()
    }

    pub fn set_viewport_scroll(&mut self, scroll: crate::Point<f64>) {
        self.nodes.set_viewport_scroll(scroll);
        self.resolve_dirty = true;
    }

    /// Find the node targeted by a URL fragment (the `#...` part of a URL).
    ///
    /// Per the HTML spec, this is the element whose `id` matches the fragment, falling
    /// back to the first `<a>` element whose `name` attribute matches.
    pub fn get_fragment_target(&self, fragment: &str) -> Option<NodeId> {
        if let Some(node_id) = self.get_element_by_id(fragment) {
            return Some(node_id);
        }

        // Fall back to a named anchor: `<a name="...">`
        self.nodes.iter().find_map(|(id, node)| {
            let el = node.element_data()?;
            (el.name.local == local_name!("a") && el.attr(local_name!("name")) == Some(fragment))
                .then_some(id)
        })
    }

    /// `node_id`'s document-relative position and unrounded (sub-pixel) layout in physical
    /// coordinates, for CSSOM geometry APIs such as `getBoundingClientRect`.
    #[cfg(not(feature = "writing-mode"))]
    pub(crate) fn physical_unrounded_geometry(
        &self,
        node_id: NodeId,
        scrolls: ScrollOffsets,
    ) -> (crate::util::Point<f32>, taffy::Layout) {
        let mut layout = *self.nodes[node_id].unrounded_layout();
        let (pos, size) = self.column_mapped_box(node_id, layout.size, scrolls, FragmentSpan::All);
        layout.size = size;
        (crate::util::Point { x: pos.x, y: pos.y }, layout)
    }

    #[cfg(not(feature = "writing-mode"))]
    pub(crate) fn first_fragment_origin(
        &self,
        node_id: NodeId,
        scrolls: ScrollOffsets,
    ) -> crate::util::Point<f32> {
        let size = self.nodes[node_id].unrounded_layout().size;
        let (pos, _) = self.column_mapped_box(node_id, size, scrolls, FragmentSpan::First);
        crate::util::Point { x: pos.x, y: pos.y }
    }

    #[cfg(not(feature = "writing-mode"))]
    pub(crate) fn physical_unrounded_layout(&self, node_id: NodeId) -> taffy::Layout {
        *self.nodes[node_id].unrounded_layout()
    }

    #[cfg(not(feature = "writing-mode"))]
    pub(crate) fn column_mapped_fragment(
        &self,
        root_id: NodeId,
        pos: taffy::Point<f32>,
        size: taffy::Size<f32>,
        scrolls: ScrollOffsets,
    ) -> (taffy::Point<f32>, taffy::Size<f32>) {
        let span = FragmentSpan::All;
        self.column_mapped_content(Some(root_id), pos, size, scrolls, span)
    }

    pub(crate) fn column_mapped_box(
        &self,
        node_id: NodeId,
        size: taffy::Size<f32>,
        scrolls: ScrollOffsets,
        span: FragmentSpan,
    ) -> (taffy::Point<f32>, taffy::Size<f32>) {
        let node = &self.nodes[node_id];
        let pos = node.unrounded_layout().location + node.sticky_offset();
        self.column_mapped_content(node.containing_block(), pos, size, scrolls, span)
    }

    pub(crate) fn column_mapped_content(
        &self,
        container: Option<NodeId>,
        mut pos: taffy::Point<f32>,
        mut size: taffy::Size<f32>,
        scrolls: ScrollOffsets,
        span: FragmentSpan,
    ) -> (taffy::Point<f32>, taffy::Size<f32>) {
        let mut scroller = ScrollerBox::new(span);
        let mut current = container;
        while let Some(id) = current {
            let node = &self.nodes[id];
            if let Some(columns) = node.columns() {
                (pos, size) = scroller.place(columns, pos, size);
            }
            pos = scrolls.apply(pos, node);
            let location = node.unrounded_layout().location;
            scroller.leave(node, location, node.unrounded_layout().size);
            pos = pos + location + node.sticky_offset();
            current = node.containing_block();
        }
        (pos, size)
    }

    fn has_column_ancestor(&self, node_id: NodeId) -> bool {
        let mut current = self.nodes[node_id].containing_block();
        while let Some(id) = current {
            if self.nodes[id].columns().is_some() {
                return true;
            }
            current = self.nodes[id].containing_block();
        }
        false
    }

    /// Computes the size and position of the `Node` relative to the viewport
    pub fn get_client_bounding_rect(&self, node_id: NodeId) -> Option<BoundingRect> {
        if !self.get_node(node_id).is_some_and(Node::has_boxes) {
            return None;
        }
        // Non-atomic inline elements have no layout box of their own: return
        // the union of their per-line-box fragment rects.
        if let Some(rects) = self.inline_fragment_rects(node_id) {
            return rects.reduce(BoundingRect::union);
        }
        self.box_client_rect(node_id)
    }

    fn box_client_rect(&self, node_id: NodeId) -> Option<BoundingRect> {
        let node = self.get_node(node_id)?;
        let (pos, layout) = self.physical_unrounded_geometry(node_id, ScrollOffsets::Applied);
        let size = layout.size;
        let scale = self.viewport().scale_f64();
        let (top, height) = self.inline_ruby_extent(node).unwrap_or((0.0, size.height));

        Some(BoundingRect {
            x: snap_to_layout_unit(f64::from(pos.x) - self.viewport_scroll().x, scale),
            y: snap_to_layout_unit(f64::from(pos.y + top) - self.viewport_scroll().y, scale),
            width: snap_to_layout_unit(f64::from(size.width), scale),
            height: snap_to_layout_unit(f64::from(height), scale),
        })
    }

    /// CSSOM View's `offsetLeft`/`offsetTop`/`offsetWidth`/`offsetHeight` as a single rect:
    /// the node's border box, positioned relative to the padding edge of its `offsetParent`
    /// (or to the initial containing block when the `offsetParent` is a non-positioned
    /// `body`, or there is none).
    ///
    /// Nodes with their own layout box use that box directly. Non-atomic inline elements
    /// have no layout box: they use the bounding box of their per-line-box fragments, and
    /// their `offsetParent` is resolved from the containing inline root.
    pub fn offset_rect(&self, node_id: NodeId) -> Option<BoundingRect> {
        let node = self.get_node(node_id)?;
        let display = node.primary_styles()?.get_box().display;
        if display.is_none() || display.is_contents() {
            return None;
        }

        // Nodes with their own layout box: use it directly
        let Some(fragments) = self.inline_fragment_boxes_mapped(node_id, ScrollOffsets::Ignored)
        else {
            if self.has_column_ancestor(node_id) {
                return Some(self.column_offset_rect(node, node_id));
            }
            let pos = node.offset_top_left();
            let size = node.unrounded_layout().size;
            #[cfg(feature = "writing-mode")]
            let size = match node.containing_block() {
                Some(parent) if self.nodes[parent].layout_data().writing_mode.is_vertical() => {
                    size.transpose()
                }
                _ => size,
            };
            let (top, height) = self.inline_ruby_extent(node).unwrap_or((0.0, size.height));
            return Some(BoundingRect {
                x: f64::from(pos.x),
                y: f64::from(pos.y + top),
                width: f64::from(size.width),
                height: f64::from(height),
            });
        };

        let rects: Vec<BoundingRect> = fragments
            .map(|(pos, size)| BoundingRect {
                x: f64::from(pos.x),
                y: f64::from(pos.y),
                width: f64::from(size.width),
                height: f64::from(size.height),
            })
            .collect();
        let first = *rects.first()?;
        let bounds = rects.into_iter().reduce(BoundingRect::union)?;
        let mut left = first.x;
        let mut top = first.y;

        if let Some(parent) = node
            .offset_parent()
            .filter(|parent| !parent.is_static_body())
        {
            let origin = self.offset_parent_padding_origin(parent);
            left -= f64::from(origin.x);
            top -= f64::from(origin.y);
        }

        Some(BoundingRect {
            x: left,
            y: top,
            width: bounds.width,
            height: bounds.height,
        })
    }

    fn offset_parent_padding_origin(&self, parent: &Node) -> crate::util::Point<f32> {
        let first = self
            .inline_fragment_boxes_mapped(parent.id, ScrollOffsets::Ignored)
            .and_then(|mut fragments| fragments.next());
        let (origin, border) = if let Some((pos, _)) = first {
            (
                crate::util::Point { x: pos.x, y: pos.y },
                taffy::Point { x: 0.0, y: 0.0 },
            )
        } else {
            let border = self.physical_unrounded_layout(parent.id).border;
            let origin = self.first_fragment_origin(parent.id, ScrollOffsets::Ignored);
            (
                origin,
                taffy::Point {
                    x: border.left,
                    y: border.top,
                },
            )
        };
        crate::util::Point {
            x: origin.x + border.x,
            y: origin.y + border.y,
        }
    }

    fn column_offset_rect(&self, node: &Node, node_id: NodeId) -> BoundingRect {
        let (_, layout) = self.physical_unrounded_geometry(node_id, ScrollOffsets::Ignored);
        let origin = self.first_fragment_origin(node_id, ScrollOffsets::Ignored);
        let mut left = f64::from(origin.x);
        let mut top = f64::from(origin.y);
        if let Some(parent) = node
            .offset_parent()
            .filter(|parent| !parent.is_static_body())
        {
            let base = self.offset_parent_padding_origin(parent);
            left -= f64::from(base.x);
            top -= f64::from(base.y);
        }
        let (ruby_top, height) = self
            .inline_ruby_extent(node)
            .unwrap_or((0.0, layout.size.height));
        BoundingRect {
            x: left,
            y: top + f64::from(ruby_top),
            width: f64::from(layout.size.width),
            height: f64::from(height),
        }
    }

    /// Computes the sizes and positions of the `Node`'s box fragments relative to the
    /// viewport (CSSOM `getClientRects()` semantics).
    pub fn node_client_rects(&self, node_id: NodeId) -> Vec<BoundingRect> {
        if !self.get_node(node_id).is_some_and(Node::has_boxes) {
            return Vec::new();
        }
        match self.inline_fragment_rects(node_id) {
            Some(rects) => rects.collect(),
            None => self.box_client_rect(node_id).into_iter().collect(),
        }
    }

    /// Computes per-line-box fragment rects for a non-atomic inline element by walking
    /// the containing inline root's text layout. Returns `None` for nodes that have
    /// their own layout box (which should use `get_client_bounding_rect` instead).
    pub fn inline_fragment_rects(
        &self,
        node_id: NodeId,
    ) -> Option<impl Iterator<Item = BoundingRect> + '_> {
        let fragments = self.inline_fragment_page_boxes(node_id)?;
        let scroll = self.viewport_scroll();
        let scale = self.viewport().scale_f64();
        Some(fragments.map(move |(pos, size)| BoundingRect {
            x: snap_to_layout_unit(f64::from(pos.x) - scroll.x, scale),
            y: snap_to_layout_unit(f64::from(pos.y) - scroll.y, scale),
            width: snap_to_layout_unit(f64::from(size.width), scale),
            height: snap_to_layout_unit(f64::from(size.height), scale),
        }))
    }

    pub(crate) fn primary_font_extent(&self, node: &Node) -> Option<crate::node::FontExtent> {
        let style = node.primary_styles()?;
        let font = style.get_font();
        let metrics = self.cached_form_control_metrics(
            font,
            font.font_size.used_size.0.px(),
            self.viewport().scale(),
        )?;
        Some(crate::node::FontExtent {
            ascent: metrics.ascent,
            descent: metrics.descent,
        })
    }

    pub(crate) fn inline_ruby_extent(&self, node: &Node) -> Option<(f32, f32)> {
        let baseline = node.inline_ruby_baseline()?;
        let extent = self.primary_font_extent(node)?;
        let scale = self.viewport().scale();
        let layout = node.unrounded_layout();
        let top = baseline - extent.ascent.round() / scale - layout.padding.top - layout.border.top;
        let bottom = baseline
            + extent.descent.round() / scale
            + layout.padding.bottom
            + layout.border.bottom;
        Some((top, bottom - top))
    }

    pub fn inline_fragment_page_boxes(
        &self,
        node_id: NodeId,
    ) -> Option<impl Iterator<Item = (taffy::Point<f32>, taffy::Size<f32>)> + '_> {
        self.inline_fragment_boxes_mapped(node_id, ScrollOffsets::Applied)
    }

    fn inline_fragment_boxes_mapped(
        &self,
        node_id: NodeId,
        scrolls: ScrollOffsets,
    ) -> Option<impl Iterator<Item = (taffy::Point<f32>, taffy::Size<f32>)> + '_> {
        let node = self.get_node(node_id)?;

        // Only non-atomic inline elements lack their own layout box: they are
        // flattened into the containing inline root's text layout as style spans.
        let fragments = node.inline_fragment_boxes(self.primary_font_extent(node))?;
        let inline_root = node.inline_root_ancestor()?;

        // Fragment boxes are relative to the inline root's border box.
        let root_id = inline_root.id;
        let (root_pos, _) = self.physical_unrounded_geometry(root_id, scrolls);
        let root_pos = scrolls.apply(
            taffy::Point {
                x: root_pos.x,
                y: root_pos.y,
            },
            inline_root,
        );
        let in_columns =
            self.has_column_ancestor(root_id) || self.nodes[root_id].columns().is_some();

        Some(fragments.map(move |rect| {
            let pos = taffy::Point {
                x: rect.left,
                y: rect.top,
            };
            let size = taffy::Size {
                width: rect.right - rect.left,
                height: rect.bottom - rect.top,
            };
            if in_columns {
                return self.column_mapped_fragment(root_id, pos, size, scrolls);
            }
            let pos = taffy::Point {
                x: root_pos.x + pos.x,
                y: root_pos.y + pos.y,
            };
            (pos, size)
        }))
    }

    /// The first element in tree order with the given tag name. The root element and
    /// its children are checked first as a fast path before a full tree search, making
    /// this suitable for the `documentElement`/`head`/`body` document accessors.
    pub fn find_element_by_tag_name(&self, tag: &LocalName) -> Option<&Node> {
        let root = self.try_root_element()?;
        if root.data.is_element_with_tag_name(tag) {
            return Some(root);
        }
        root.children
            .iter()
            .copied()
            .find(|child_id| {
                self.get_node(*child_id)
                    .is_some_and(|child| child.data.is_element_with_tag_name(tag))
            })
            .or_else(|| {
                TreeTraverser::new(self)
                    .find(|node_id| self.nodes[*node_id].data.is_element_with_tag_name(tag))
            })
            .map(|node_id| &self.nodes[node_id])
    }

    /// The document's `body` element, as for `document.body`
    pub fn find_body_node(&self) -> Option<&Node> {
        self.find_element_by_tag_name(&local_name!("body"))
    }

    /// The document's `head` element, as for `document.head`
    pub fn find_head_node(&self) -> Option<&Node> {
        self.find_element_by_tag_name(&local_name!("head"))
    }

    /// The document's `title` element
    pub fn find_title_node(&self) -> Option<&Node> {
        self.find_element_by_tag_name(&local_name!("title"))
    }

    pub fn with_text_input(
        &mut self,
        node_id: NodeId,
        cb: impl FnOnce(PlainEditorDriver<TextBrush>),
    ) {
        let Some(node) = self.nodes.get_mut(node_id) else {
            return;
        };

        if let Some(text_input) = node
            .element_data_mut()
            .and_then(|el| el.text_input_data_mut())
        {
            cb(text_input.editor.driver(
                &mut self.font_ctx.lock().expect("font_ctx mutex poisoned"),
                &mut self.layout_ctx,
            ));
        }
    }

    /// Recompute the scroll offset of the text input at `node_id` (if any) so that its caret
    /// remains visible within the input's content box.
    pub(crate) fn clamp_text_input_scroll(&mut self, node_id: NodeId) {
        let Some(node) = self.nodes.get_mut(node_id) else {
            return;
        };

        let content_box_width = node.final_layout().content_box_width();
        let content_box_height = node.final_layout().content_box_height();

        if let Some(text_input) = node
            .element_data_mut()
            .and_then(|el| el.text_input_data_mut())
        {
            text_input.clamp_scroll_offset(content_box_width, content_box_height);
        }
    }

    pub(crate) fn compute_has_canvas(&self) -> bool {
        TreeTraverser::new(self).any(|node_id| {
            let node = &self.nodes[node_id];
            node.element_data().is_some_and(|element| {
                element.name.local == local_name!("canvas")
                    && matches!(element.special_data, SpecialElementData::Canvas(_))
            })
        })
    }

    // Text selection methods

    /// Find the text position (`inline_root_id`, `byte_offset`) at a given point.
    /// Uses `hit()` for proper coordinate transformation, then finds the inline root
    /// and byte offset.
    pub fn find_text_position(&self, pos_x: f32, pos_y: f32) -> Option<(NodeId, usize)> {
        let Some(hit) = self.hit(pos_x, pos_y) else {
            let root = self.try_root_element()?;
            let location = root.final_layout().location;
            return self.nearest_text_position(root, pos_x - location.x, pos_y - location.y);
        };
        let hit_node = self.get_node(hit.node_id)?;
        let Some(inline_root) = hit_node.inline_root_ancestor() else {
            let scroll = hit_node.scroll_offset();
            let local_x = hit.x - scroll.x.to_f32()?;
            let local_y = hit.y - scroll.y.to_f32()?;
            return self.nearest_text_position(hit_node, local_x, local_y);
        };
        let display = hit_node.display_constructed_as();
        let is_inline_span =
            display.outside() == DisplayOutside::Inline && display.inside() == DisplayInside::Flow;
        let (local_x, local_y) = if hit.is_text || hit_node.id == inline_root.id || is_inline_span {
            (hit.x, hit.y)
        } else {
            self.point_in_inline_root(hit_node, inline_root, hit.x, hit.y)?
        };
        let byte_offset = inline_root.text_offset_at_point(local_x, local_y)?;
        Some((inline_root.id, byte_offset))
    }

    fn point_in_inline_root(
        &self,
        from: &Node,
        root: &Node,
        pos_x: f32,
        pos_y: f32,
    ) -> Option<(f32, f32)> {
        let (mut local_x, mut local_y) = (pos_x, pos_y);
        let mut node = from;
        while node.id != root.id {
            let scroll = node.scroll_offset();
            let location = node.final_layout().location;
            local_x += location.x - scroll.x.to_f32()?;
            local_y += location.y - scroll.y.to_f32()?;
            node = self.get_node(node.layout_parent.get()?)?;
        }
        let layout = root.final_layout();
        Some((
            local_x - layout.padding.left - layout.border.left,
            local_y - layout.padding.top - layout.border.top,
        ))
    }

    fn nearest_text_position(
        &self,
        node: &Node,
        pos_x: f32,
        pos_y: f32,
    ) -> Option<(NodeId, usize)> {
        let scroll = node.scroll_offset();
        let local_x = pos_x + scroll.x.to_f32()?;
        let local_y = pos_y + scroll.y.to_f32()?;
        if node.flags.is_inline_root() {
            let layout = node.final_layout();
            let inset_x = layout.padding.left + layout.border.left;
            let inset_y = layout.padding.top + layout.border.top;
            return Some((
                node.id,
                node.text_offset_at_point(local_x - inset_x, local_y - inset_y)?,
            ));
        }
        let writing_mode = node.primary_styles().map(|style| style.writing_mode);
        let is_vertical = writing_mode.is_some_and(|mode| mode.is_vertical());
        let is_flipped = is_vertical && !writing_mode.is_some_and(|mode| mode.is_vertical_lr());
        let width = node.final_layout().size.width;
        let block_span = |child: &Node| {
            let layout = child.final_layout();
            let (start, size) = if is_vertical {
                (layout.location.x, layout.size.width)
            } else {
                (layout.location.y, layout.size.height)
            };
            if is_flipped {
                (width - start - size, width - start)
            } else {
                (start, start + size)
            }
        };
        let point = match (is_vertical, is_flipped) {
            (false, _) => local_y,
            (true, false) => local_x,
            (true, true) => width - local_x,
        };
        let candidates: Vec<&Node> = node
            .layout_children()
            .into_iter()
            .flatten()
            .filter_map(|id| self.get_node(*id))
            .filter(|child| is_caret_candidate(child))
            .collect();
        let last = *candidates.last()?;
        let is_block_flow = matches!(
            node.display_constructed_as().inside(),
            DisplayInside::Flow | DisplayInside::FlowRoot
        );
        let chosen = if !is_block_flow {
            candidates
                .iter()
                .copied()
                .min_by(|first, second| {
                    distance_to(first, local_x, local_y)
                        .total_cmp(&distance_to(second, local_x, local_y))
                })
                .unwrap_or(last)
        } else if point >= block_span(last).0 {
            last
        } else {
            candidates
                .iter()
                .copied()
                .find(|child| point < block_span(child).1)
                .unwrap_or(last)
        };
        let location = chosen.final_layout().location;
        self.nearest_text_position(chosen, local_x - location.x, local_y - location.y)
    }

    /// Set the text selection range (creates a new selection from anchor to focus)
    pub fn set_text_selection(
        &mut self,
        anchor_node: NodeId,
        anchor_offset: usize,
        focus_node: NodeId,
        focus_offset: usize,
    ) {
        self.text_selection =
            TextSelection::new(anchor_node, anchor_offset, focus_node, focus_offset);

        // For anonymous blocks, switch to storing parent+sibling_index (stable reference)
        if let (Some(parent), Some(idx)) = self.anonymous_block_location(anchor_node) {
            self.text_selection
                .anchor
                .set_anonymous(parent, idx, anchor_offset);
        }
        if let (Some(parent), Some(idx)) = self.anonymous_block_location(focus_node) {
            self.text_selection
                .focus
                .set_anonymous(parent, idx, focus_offset);
        }
        self.bump_global_paint_epoch();
    }

    /// Get the parent ID and sibling index for a node if it's an anonymous block.
    /// Returns (None, None) for non-anonymous blocks.
    fn anonymous_block_location(&self, node_id: NodeId) -> (Option<NodeId>, Option<usize>) {
        let Some(node) = self.get_node(node_id) else {
            return (None, None);
        };

        if !node.is_anonymous() {
            return (None, None);
        }

        let Some(parent_id) = node.parent else {
            return (None, None);
        };

        let Some(parent) = self.get_node(parent_id) else {
            return (Some(parent_id), None);
        };

        let Some(children) = parent.layout_children() else {
            return (Some(parent_id), None);
        };

        // Find the index of this anonymous block among siblings
        let mut anon_index = 0;
        for &child_id in children {
            if child_id == node_id {
                return (Some(parent_id), Some(anon_index));
            }
            if self.get_node(child_id).is_some_and(Node::is_anonymous) {
                anon_index += 1;
            }
        }

        (Some(parent_id), None)
    }

    /// Clear the text selection
    pub fn clear_text_selection(&mut self) {
        if self.text_selection.is_active() {
            self.bump_global_paint_epoch();
        }
        self.text_selection.clear();
    }

    /// Update the selection focus point (used during mouse drag to extend selection).
    pub fn update_selection_focus(&mut self, focus_node: NodeId, focus_offset: usize) {
        // For anonymous blocks, store parent+sibling_index; otherwise store node directly
        if let (Some(parent), Some(idx)) = self.anonymous_block_location(focus_node) {
            self.text_selection
                .focus
                .set_anonymous(parent, idx, focus_offset);
        } else {
            self.text_selection.set_focus(focus_node, focus_offset);
        }
        self.bump_global_paint_epoch();
    }

    /// Extend text selection to the given point. Returns true if selection was updated.
    /// This is a convenience method that combines `find_text_position` and `update_selection_focus`.
    pub fn extend_text_selection_to_point(&mut self, pos_x: f32, pos_y: f32) -> bool {
        if !self.text_selection.anchor.is_some() {
            return false;
        }

        if let Some((node, offset)) = self.find_text_position(pos_x, pos_y) {
            self.update_selection_focus(node, offset);
            self.shell_provider.request_redraw();
            true
        } else {
            false
        }
    }

    /// Find the Nth anonymous block under a parent.
    pub(crate) fn find_anonymous_block_by_index(
        &self,
        parent_id: NodeId,
        target_index: usize,
    ) -> Option<NodeId> {
        let parent = self.get_node(parent_id)?;
        let children = parent.layout_children()?;

        children
            .iter()
            .filter(|&&child_id| self.get_node(child_id).is_some_and(Node::is_anonymous))
            .nth(target_index)
            .copied()
    }

    /// Check if there is an active (non-empty) text selection
    pub fn has_text_selection(&self) -> bool {
        self.text_selection.is_active()
    }

    /// Get the selected text content, supporting selection across multiple inline roots.
    pub fn get_selected_text(&self) -> Option<String> {
        let ranges = self.get_text_selection_ranges();
        if ranges.is_empty() {
            return None;
        }

        let mut result = String::new();
        for (node_id, start, end) in &ranges {
            let node = self.get_node(*node_id)?;
            let element_data = node.element_data()?;
            let inline_layout = element_data.inline_layout_data.as_ref()?;

            if *end > inline_layout.text.len() {
                continue;
            }

            if !result.is_empty() {
                result.push(' ');
            }
            result.extend(
                inline_layout.text[*start..*end]
                    .char_indices()
                    .filter(|&(offset, ch)| !inline_layout.is_generated_char(start + offset, ch))
                    .map(|(_, ch)| ch),
            );
        }

        if result.is_empty() {
            None
        } else {
            Some(result)
        }
    }

    /// Get all selection ranges as `Vec<(node_id, start_offset, end_offset)>`.
    /// Returns empty vec if no selection.
    pub fn get_text_selection_ranges(&self) -> Vec<(NodeId, usize, usize)> {
        self.with_atomic_contents(self.inline_root_selection_ranges())
    }

    fn inline_root_selection_ranges(&self) -> Vec<(NodeId, usize, usize)> {
        let lookup = |parent_id, idx| self.find_anonymous_block_by_index(parent_id, idx);

        let Some(anchor_node) = self.text_selection.anchor.resolve_node_id(lookup) else {
            return Vec::new();
        };
        let Some(focus_node) = self.text_selection.focus.resolve_node_id(lookup) else {
            return Vec::new();
        };

        // Guard against stale selection endpoints: nodes may have been removed from
        // the document (e.g. by script) since the selection was made.
        let node_is_in_doc = |node_id: NodeId| {
            self.nodes
                .get(node_id)
                .is_some_and(|node| node.flags.is_in_document())
        };
        if !node_is_in_doc(anchor_node) || !node_is_in_doc(focus_node) {
            return Vec::new();
        }

        // Single node selection
        if anchor_node == focus_node {
            let start = self
                .text_selection
                .anchor
                .offset
                .min(self.text_selection.focus.offset);
            let end = self
                .text_selection
                .anchor
                .offset
                .max(self.text_selection.focus.offset);

            if start == end {
                return Vec::new();
            }
            return vec![(anchor_node, start, end)];
        }

        // Multi-node selection: collect all inline roots between anchor and focus
        let inline_roots = self.collect_inline_roots_in_range(anchor_node, focus_node);
        if inline_roots.is_empty() {
            return Vec::new();
        }

        // Determine document order using the collected inline_roots order
        // (inline_roots is already in document order from first to last)
        let first_in_roots = inline_roots[0];

        let (first_node, first_offset, last_node, last_offset) =
            if first_in_roots == anchor_node || (first_in_roots != focus_node) {
                // anchor is first (or neither endpoint is in roots, which shouldn't happen)
                (
                    anchor_node,
                    self.text_selection.anchor.offset,
                    focus_node,
                    self.text_selection.focus.offset,
                )
            } else {
                // focus is first
                (
                    focus_node,
                    self.text_selection.focus.offset,
                    anchor_node,
                    self.text_selection.anchor.offset,
                )
            };

        let mut ranges = Vec::with_capacity(inline_roots.len());

        for &node_id in &inline_roots {
            let Some(node) = self.get_node(node_id) else {
                continue;
            };
            let Some(element_data) = node.element_data() else {
                continue;
            };
            let Some(inline_layout) = element_data.inline_layout_data.as_ref() else {
                continue;
            };

            let text_len = inline_layout.text.len();

            if node_id == first_node && node_id == last_node {
                let start = first_offset.min(last_offset);
                let end = first_offset.max(last_offset);
                if start < end && end <= text_len {
                    ranges.push((node_id, start, end));
                }
            } else if node_id == first_node {
                if first_offset < text_len {
                    ranges.push((node_id, first_offset, text_len));
                }
            } else if node_id == last_node {
                if last_offset > 0 && last_offset <= text_len {
                    ranges.push((node_id, 0, last_offset));
                }
            } else if text_len > 0 {
                ranges.push((node_id, 0, text_len));
            }
        }

        ranges
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoundingRect {
    #[expect(
        clippy::min_ident_chars,
        reason = "public DOMRect/BoundingRect coordinate field"
    )]
    pub x: f64,
    #[expect(
        clippy::min_ident_chars,
        reason = "public DOMRect/BoundingRect coordinate field"
    )]
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl BoundingRect {
    /// The smallest rect containing both `self` and `other`.
    #[must_use]
    pub fn union(self, other: BoundingRect) -> BoundingRect {
        let left = self.x.min(other.x);
        let top = self.y.min(other.y);
        BoundingRect {
            x: left,
            y: top,
            width: (self.x + self.width).max(other.x + other.width) - left,
            height: (self.y + self.height).max(other.y + other.height) - top,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FocusRing {
    Shown,
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScrollOffsets {
    Applied,
    Ignored,
}

impl ScrollOffsets {
    pub(crate) fn apply(self, pos: taffy::Point<f32>, container: &Node) -> taffy::Point<f32> {
        let scroll = container.scroll_offset();
        match self {
            Self::Applied => taffy::Point {
                x: pos.x - scroll.x.to_f32().unwrap_or(0.0),
                y: pos.y - scroll.y.to_f32().unwrap_or(0.0),
            },
            Self::Ignored => pos,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum FragmentSpan {
    #[default]
    All,
    First,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ScrollerBox {
    scroller: Option<(taffy::Point<f32>, taffy::Size<f32>)>,
    span: FragmentSpan,
}

impl ScrollerBox {
    pub(crate) fn new(span: FragmentSpan) -> Self {
        Self {
            scroller: None,
            span,
        }
    }

    pub(crate) fn place(
        &mut self,
        columns: &crate::layout::multicol::ColumnLayout,
        pos: taffy::Point<f32>,
        size: taffy::Size<f32>,
    ) -> (taffy::Point<f32>, taffy::Size<f32>) {
        let Some((location, extent)) = self.scroller else {
            return match self.span {
                FragmentSpan::All => columns.visual_box(pos, size),
                FragmentSpan::First => columns.first_box(pos, size),
            };
        };
        let shift = columns.shift_at(location, extent);
        self.scroller = Some((location + shift, extent));
        (pos + shift, size)
    }

    pub(crate) fn leave(
        &mut self,
        container: &Node,
        location: taffy::Point<f32>,
        size: taffy::Size<f32>,
    ) {
        if container.is_scroll_container() {
            self.scroller = Some((taffy::Point::ZERO, size));
        }
        self.scroller = self
            .scroller
            .map(|(origin, extent)| (origin + location, extent));
    }
}

/// Snap a CSSOM geometry value to a 1/64 device pixel grid (the precision of Blink's
/// `LayoutUnit`, which lays out in device pixels). Layout values are accumulated in `f32`, so
/// e.g. seven `55/7`-wide flex items would otherwise end at `55.0000005` and appear to overflow
/// their 55px container.
pub(crate) fn snap_to_layout_unit(value: f64, scale: f64) -> f64 {
    let steps = if scale.is_finite() && scale > 0.0 {
        64.0 * scale
    } else {
        64.0
    };
    (value * steps).round() / steps
}

fn viewport_css_size(viewport: &Viewport) -> taffy::Size<f32> {
    let (width, height) = viewport.logical_size();
    taffy::Size { width, height }
}

fn distance_to(node: &Node, pos_x: f32, pos_y: f32) -> f32 {
    let layout = node.final_layout();
    let left = layout.location.x;
    let top = layout.location.y;
    let across = (left - pos_x)
        .max(pos_x - left - layout.size.width)
        .max(0.0);
    let down = (top - pos_y).max(pos_y - top - layout.size.height).max(0.0);
    across * across + down * down
}

fn is_caret_candidate(node: &Node) -> bool {
    use style::computed_values::float::T as Float;
    use style::computed_values::visibility::T as Visibility;
    let size = node.final_layout().size;
    let is_visible_in_flow = node.primary_styles().is_some_and(|style| {
        style.clone_visibility() == Visibility::Visible && style.clone_float() == Float::None
    });
    size.width > 0.0 && size.height > 0.0 && is_visible_in_flow && !node.is_out_of_flow()
}

fn is_style_image(msg: &DocumentEvent) -> bool {
    let DocumentEvent::ResourceLoad(res) = msg else {
        return false;
    };
    #[cfg(feature = "svg")]
    let Ok(Resource::Image(kind, ..) | Resource::Svg(kind, _)) = &res.result else {
        return false;
    };
    #[cfg(not(feature = "svg"))]
    let Ok(Resource::Image(kind, ..)) = &res.result else {
        return false;
    };
    matches!(
        kind,
        ImageType::Background(_) | ImageType::Mask(_) | ImageType::Border(_)
    )
}

impl Drop for BaseDocument {
    fn drop(&mut self) {
        self.clear_retained_scene_cache();
        #[cfg(feature = "devtools")]
        if let Some(provider) = &self.devtools_provider {
            provider.document_dropped();
        }
    }
}

impl AsRef<BaseDocument> for BaseDocument {
    fn as_ref(&self) -> &BaseDocument {
        self
    }
}

impl AsMut<BaseDocument> for BaseDocument {
    fn as_mut(&mut self) -> &mut BaseDocument {
        self
    }
}

#[cfg(test)]
mod zoom_tests {
    use super::*;
    use pageframe_traits::shell::ColorScheme;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct CountingShellProvider {
        redraw_count: AtomicUsize,
    }
    impl ShellProvider for CountingShellProvider {
        fn request_redraw(&self) {
            self.redraw_count.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn zoom_requests_redraw() {
        let shell_provider = Arc::new(CountingShellProvider::default());
        let shell: Arc<dyn ShellProvider> = Arc::<CountingShellProvider>::clone(&shell_provider);
        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            shell_provider: Some(shell),
            ..Default::default()
        });
        doc.resolve(0.0);

        let base = shell_provider.redraw_count.load(Ordering::SeqCst);
        doc.zoom_by(0.5);
        assert!(shell_provider.redraw_count.load(Ordering::SeqCst) > base);

        let base = shell_provider.redraw_count.load(Ordering::SeqCst);
        doc.zoom_to(1.0);
        assert!(shell_provider.redraw_count.load(Ordering::SeqCst) > base);
    }
}

#[cfg(test)]
mod hover_state_tests {
    use super::*;
    use crate::{Attribute, qual_name};
    use pageframe_traits::shell::ColorScheme;
    use std::io::Write as _;

    // Build `<html><body style="margin:0"><div style="width:300px">some text
    // <div style="height:50px"></div></div></body></html>` manually (the HTML
    // parser lives in pageframe-html, which would be a circular dev-dependency).
    // The bare text next to a block sibling gets wrapped in an anonymous
    // block, which becomes the inline root: text hits report the anonymous
    // block as the hit node.
    fn make_doc() -> (BaseDocument, NodeId) {
        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        let root_id = doc.root_node().id;
        let style = |value: &str| Attribute {
            name: qual_name!("style"),
            value: value.to_string(),
        };

        let mut mutator = doc.mutate();
        let html = mutator.create_element(qual_name!("html"), vec![]);
        let body = mutator.create_element(qual_name!("body"), vec![style("margin:0")]);
        let container = mutator.create_element(qual_name!("div"), vec![style("width:300px")]);
        let text = mutator.create_text_node("some text");
        let block = mutator.create_element(qual_name!("div"), vec![style("height:50px")]);
        mutator.append_children(container, &[text, block]);
        mutator.append_children(body, &[container]);
        mutator.append_children(html, &[body]);
        mutator.append_children(root_id, &[html]);
        drop(mutator);

        doc.resolve(0.0);
        (doc, container)
    }

    /// Whether text laid out with a real (non-zero-metric) font. Without the
    /// `system-fonts` feature text measures 0x0 and text hits are impossible,
    /// making these tests vacuous.
    fn text_has_size(doc: &BaseDocument, container: NodeId) -> bool {
        doc.nodes[container].final_layout().size.height > 50.0
    }

    /// Regression test: hovering bare text wrapped in an anonymous block must
    /// report a text cursor. The hit node for such text is the anonymous
    /// inline root itself, while the *stored* hover target is canonicalized to
    /// the containing element. The cursor has to come from the precise hit
    /// node.
    #[test]
    fn hovering_text_in_anonymous_block_reports_text_cursor() {
        let (mut doc, container) = make_doc();
        if !text_has_size(&doc, container) {
            let _ = writeln!(
                std::io::stderr(),
                "skipping: no usable font (text measures 0x0)"
            );
            return;
        }

        doc.set_hover_to(5.0, 8.0);
        assert!(doc.hover_node_is_text, "expected a text hit");
        let hit_id = doc.hover_hit_node_id.expect("expected a hit node");
        assert!(
            doc.nodes[hit_id].is_anonymous(),
            "expected the hit node to be the anonymous inline root"
        );
        assert_eq!(
            doc.get_hover_node_id(),
            Some(container),
            "expected the stored hover target to be the containing element"
        );
        assert_eq!(doc.get_cursor(), Some(CursorIcon::Text));
    }

    /// Hovering the empty region of the anonymous block (right of the text) is
    /// not a text hit: default cursor, same canonical hover target.
    #[test]
    fn hovering_anonymous_block_whitespace_reports_default_cursor() {
        let (mut doc, container) = make_doc();
        if !text_has_size(&doc, container) {
            let _ = writeln!(
                std::io::stderr(),
                "skipping: no usable font (text measures 0x0)"
            );
            return;
        }

        doc.set_hover_to(250.0, 8.0);
        assert!(!doc.hover_node_is_text);
        assert_eq!(doc.get_hover_node_id(), Some(container));
        assert_eq!(doc.get_cursor(), Some(CursorIcon::Default));
    }

    /// Hovering below the content hits no box: default cursor (`None` would hide it).
    #[test]
    fn hovering_below_content_reports_default_cursor() {
        let (mut doc, _) = make_doc();

        doc.set_hover_to(5.0, 250.0);
        assert_eq!(doc.get_hover_node_id(), None);
        assert_eq!(doc.get_cursor(), Some(CursorIcon::Default));
    }
}

#[cfg(test)]
mod hover_invalidation_tests {
    use super::*;
    use crate::{Attribute, QualName, qual_name};
    use pageframe_traits::shell::ColorScheme;

    /// Build `<html><body style="margin:0"><div style="width:300px;height:100px">
    /// <span>text</span></div></body></html>` with a `div:hover` rule.
    fn make_doc() -> (BaseDocument, NodeId, NodeId) {
        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        let sheet = UserAgentStylesheet::parse(
            "div:hover { background-color: rgb(255, 0, 0); } div:hover span { color: rgb(0, 255, 0); }",
        );
        doc.add_user_agent_stylesheet(sheet);
        let root_id = doc.root_node().id;
        let style = |value: &str| Attribute {
            name: qual_name!("style"),
            value: value.to_string(),
        };

        let mut mutator = doc.mutate();
        let html = mutator.create_element(qual_name!("html"), vec![]);
        let body = mutator.create_element(qual_name!("body"), vec![style("margin:0")]);
        let div =
            mutator.create_element(qual_name!("div"), vec![style("width:300px;height:100px")]);
        let span = mutator.create_element(qual_name!("span"), vec![]);
        let text = mutator.create_text_node("some text");
        mutator.append_children(span, &[text]);
        mutator.append_children(div, &[span]);
        mutator.append_children(body, &[div]);
        mutator.append_children(html, &[body]);
        mutator.append_children(root_id, &[html]);
        drop(mutator);

        doc.resolve(0.0);
        (doc, div, span)
    }

    fn bg_color(doc: &BaseDocument, id: NodeId) -> String {
        format!(
            "{:?}",
            doc.nodes[id]
                .primary_styles()
                .unwrap()
                .get_background()
                .background_color
        )
    }

    fn text_color(doc: &BaseDocument, id: NodeId) -> String {
        format!(
            "{:?}",
            doc.nodes[id].primary_styles().unwrap().clone_color()
        )
    }

    #[test]
    fn hover_styles_apply_and_clear() {
        let (mut doc, div, span) = make_doc();
        let initial_bg = bg_color(&doc, div);
        let initial_color = text_color(&doc, span);

        // Hover the div
        doc.set_hover_to(10.0, 10.0);
        assert!(doc.nodes[div].is_hovered());
        doc.resolve(0.0);
        let hovered_bg = bg_color(&doc, div);
        let hovered_color = text_color(&doc, span);
        assert_ne!(initial_bg, hovered_bg, "hover should change div background");
        assert_ne!(
            initial_color, hovered_color,
            "hover should change span color"
        );

        // Move the pointer off the div (below it, over the body)
        doc.set_hover_to(10.0, 200.0);
        assert!(!doc.nodes[div].is_hovered());
        doc.resolve(0.0);
        assert_eq!(
            bg_color(&doc, div),
            initial_bg,
            "unhover should restore div background"
        );
        assert_eq!(
            text_color(&doc, span),
            initial_color,
            "unhover should restore span color"
        );
    }

    /// Mimics BBC's headline hover pattern: `a:link:hover .headline` with the
    /// headline several levels below the anchor.
    #[test]
    fn ancestor_hover_with_link_state_updates_descendant() {
        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        let sheet = UserAgentStylesheet::parse(
            ".promo:link:hover .headline, .promo:visited:hover .headline { color: rgb(184, 0, 0); text-decoration-line: underline; }",
        );
        doc.add_user_agent_stylesheet(sheet);
        let root_id = doc.root_node().id;
        let attr = |name: QualName, value: &str| Attribute {
            name,
            value: value.to_string(),
        };

        let mut mutator = doc.mutate();
        let html = mutator.create_element(qual_name!("html"), vec![]);
        let body = mutator.create_element(
            qual_name!("body"),
            vec![attr(qual_name!("style"), "margin:0")],
        );
        let anchor = mutator.create_element(
            qual_name!("a"),
            vec![
                attr(qual_name!("href"), "https://example.com"),
                attr(qual_name!("class"), "promo"),
                attr(
                    qual_name!("style"),
                    "display:block;width:300px;height:100px",
                ),
            ],
        );
        let paragraph = mutator.create_element(qual_name!("p"), vec![]);
        let span = mutator.create_element(
            qual_name!("span"),
            vec![attr(qual_name!("class"), "headline")],
        );
        let text = mutator.create_text_node("Headline text");
        mutator.append_children(span, &[text]);
        mutator.append_children(paragraph, &[span]);
        mutator.append_children(anchor, &[paragraph]);
        mutator.append_children(body, &[anchor]);
        mutator.append_children(html, &[body]);
        mutator.append_children(root_id, &[html]);
        drop(mutator);

        doc.resolve(0.0);
        let initial_color = text_color(&doc, span);

        doc.set_hover_to(10.0, 10.0);
        assert!(doc.nodes[anchor].is_hovered());
        doc.resolve(0.0);
        let hovered_color = text_color(&doc, span);
        assert_ne!(
            initial_color, hovered_color,
            "hovering the anchor should change the headline color"
        );

        doc.set_hover_to(10.0, 200.0);
        assert!(!doc.nodes[anchor].is_hovered());
        doc.resolve(0.0);
        assert_eq!(
            text_color(&doc, span),
            initial_color,
            "unhovering the anchor should restore the headline color"
        );
    }

    /// Toggling a checkbox must invalidate `:checked`-dependent styles.
    #[test]
    fn checkbox_toggle_updates_checked_styles() {
        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        let sheet = UserAgentStylesheet::parse(
            "input:checked { color: rgb(184, 0, 0); } input:checked + label { color: rgb(0, 184, 0); }",
        );
        doc.add_user_agent_stylesheet(sheet);
        let root_id = doc.root_node().id;
        let attr = |name: QualName, value: &str| Attribute {
            name,
            value: value.to_string(),
        };

        let mut mutator = doc.mutate();
        let html = mutator.create_element(qual_name!("html"), vec![]);
        let body = mutator.create_element(
            qual_name!("body"),
            vec![attr(qual_name!("style"), "margin:0")],
        );
        let input = mutator.create_element(
            qual_name!("input"),
            vec![attr(qual_name!("type"), "checkbox")],
        );
        let label = mutator.create_element(qual_name!("label"), vec![]);
        let text = mutator.create_text_node("label text");
        mutator.append_children(label, &[text]);
        mutator.append_children(body, &[input, label]);
        mutator.append_children(html, &[body]);
        mutator.append_children(root_id, &[html]);
        drop(mutator);

        doc.resolve(0.0);
        let initial_input_color = text_color(&doc, input);
        let initial_label_color = text_color(&doc, label);

        // Toggle the checkbox on (as the click handler does)
        doc.snapshot_node_and(input, ElementState::CHECKED, |node| {
            if let Some(el) = node.element_data_mut() {
                BaseDocument::toggle_checkbox(el);
            }
            node.mark_ancestors_dirty();
        });
        doc.resolve(0.0);
        assert_ne!(
            text_color(&doc, input),
            initial_input_color,
            "checking should change the input color"
        );
        assert_ne!(
            text_color(&doc, label),
            initial_label_color,
            "checking should change the sibling label color"
        );

        // Toggle the checkbox back off
        doc.snapshot_node_and(input, ElementState::CHECKED, |node| {
            if let Some(el) = node.element_data_mut() {
                BaseDocument::toggle_checkbox(el);
            }
            node.mark_ancestors_dirty();
        });
        doc.resolve(0.0);
        assert_eq!(
            text_color(&doc, input),
            initial_input_color,
            "unchecking should restore the input color"
        );
        assert_eq!(
            text_color(&doc, label),
            initial_label_color,
            "unchecking should restore the sibling label color"
        );
    }

    /// A repaint-only style change to an existing `::before` pseudo-element
    /// (no box construction damage) must be flushed to the pseudo-element's
    /// anonymous node during the style traversal.
    #[test]
    fn hover_updates_existing_pseudo_element_style() {
        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        let sheet = UserAgentStylesheet::parse(
            "div::before { content: \"x\"; color: rgb(1, 2, 3); } \
             div:hover::before { color: rgb(0, 0, 255); }",
        );
        doc.add_user_agent_stylesheet(sheet);
        let root_id = doc.root_node().id;
        let style = |value: &str| Attribute {
            name: qual_name!("style"),
            value: value.to_string(),
        };

        let mut mutator = doc.mutate();
        let html = mutator.create_element(qual_name!("html"), vec![]);
        let body = mutator.create_element(qual_name!("body"), vec![style("margin:0")]);
        let div = mutator.create_element(
            qual_name!("div"),
            vec![style("display:block;width:300px;height:100px")],
        );
        let text = mutator.create_text_node("some text");
        mutator.append_children(div, &[text]);
        mutator.append_children(body, &[div]);
        mutator.append_children(html, &[body]);
        mutator.append_children(root_id, &[html]);
        drop(mutator);

        doc.resolve(0.0);
        let before = doc.nodes[div].before().expect("::before node should exist");
        let initial_color = text_color(&doc, before);

        doc.set_hover_to(10.0, 10.0);
        assert!(doc.nodes[div].is_hovered());
        doc.resolve(0.0);
        assert_ne!(
            text_color(&doc, before),
            initial_color,
            "hover should change the ::before color"
        );

        doc.set_hover_to(10.0, 200.0);
        assert!(!doc.nodes[div].is_hovered());
        doc.resolve(0.0);
        assert_eq!(
            text_color(&doc, before),
            initial_color,
            "unhover should restore the ::before color"
        );
    }

    /// Background-image layers must be flushed to the node's dedicated image
    /// storage when its style changes (queued during the style traversal),
    /// now that image flushing no longer runs on every node in the flush pass.
    #[test]
    fn hover_updates_background_image_layers() {
        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        let sheet = UserAgentStylesheet::parse(
            "div { background-image: url(\"https://example.com/a.png\"); } \
             div:hover { background-image: url(\"https://example.com/b.png\"); }",
        );
        doc.add_user_agent_stylesheet(sheet);
        let root_id = doc.root_node().id;
        let style = |value: &str| Attribute {
            name: qual_name!("style"),
            value: value.to_string(),
        };

        let mut mutator = doc.mutate();
        let html = mutator.create_element(qual_name!("html"), vec![]);
        let body = mutator.create_element(qual_name!("body"), vec![style("margin:0")]);
        let div = mutator.create_element(
            qual_name!("div"),
            vec![style("display:block;width:300px;height:100px")],
        );
        mutator.append_children(body, &[div]);
        mutator.append_children(html, &[body]);
        mutator.append_children(root_id, &[html]);
        drop(mutator);

        let background_image_url = |doc: &BaseDocument, id: NodeId| -> Option<String> {
            let elem = doc.nodes[id].data.downcast_element().unwrap();
            elem.background_images()
                .first()
                .and_then(|img| img.as_ref())
                .map(|img| img.url.as_str().to_string())
        };

        doc.resolve(0.0);
        assert_eq!(
            background_image_url(&doc, div).as_deref(),
            Some("https://example.com/a.png"),
            "initial resolve should flush the background image"
        );

        doc.set_hover_to(10.0, 10.0);
        assert!(doc.nodes[div].is_hovered());
        doc.resolve(0.0);
        assert_eq!(
            background_image_url(&doc, div).as_deref(),
            Some("https://example.com/b.png"),
            "hover should flush the changed background image"
        );

        doc.set_hover_to(10.0, 200.0);
        assert!(!doc.nodes[div].is_hovered());
        doc.resolve(0.0);
        assert_eq!(
            background_image_url(&doc, div).as_deref(),
            Some("https://example.com/a.png"),
            "unhover should flush the restored background image"
        );
    }
}

#[cfg(test)]
mod picture_display_tests {
    use super::*;
    use crate::qual_name;
    use pageframe_traits::shell::ColorScheme;

    /// `<picture>` must generate a box (inline, as in browsers): the
    /// aspect-ratio wrapper pattern relies on it for its absolutely positioned
    /// child. `display: contents` would leave the `<img>` in flow instead.
    #[test]
    fn picture_is_not_display_contents() {
        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        let root_id = doc.root_node().id;
        let mut mutator = doc.mutate();
        let html = mutator.create_element(qual_name!("html"), vec![]);
        let body = mutator.create_element(qual_name!("body"), vec![]);
        let picture = mutator.create_element(qual_name!("picture"), vec![]);
        mutator.append_children(body, &[picture]);
        mutator.append_children(html, &[body]);
        mutator.append_children(root_id, &[html]);
        drop(mutator);

        doc.resolve(0.0);
        let display = doc.nodes[picture]
            .primary_styles()
            .expect("picture should be styled")
            .get_box()
            .display;
        assert!(!display.is_contents());
    }
}

#[cfg(test)]
mod inline_with_only_block_children_tests {
    use super::*;
    use crate::qual_name;
    use pageframe_traits::shell::ColorScheme;

    #[test]
    fn inline_with_only_block_children_is_detected() {
        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        doc.add_user_agent_stylesheet(crate::UserAgentStylesheet::parse(
            "html, body, div { display: block } b { display: contents }",
        ));
        let root_id = doc.root_node().id;
        let mut mutator = doc.mutate();
        let html = mutator.create_element(qual_name!("html"), vec![]);
        mutator.append_children(root_id, &[html]);
        let body = mutator.create_element(qual_name!("body"), vec![]);
        mutator.append_children(html, &[body]);

        let inline_with_block = mutator.create_element(qual_name!("span"), vec![]);
        mutator.append_children(body, &[inline_with_block]);
        let block_child = mutator.create_element(qual_name!("div"), vec![]);
        mutator.append_children(inline_with_block, &[block_child]);

        let inline_with_whitespace_and_block = mutator.create_element(qual_name!("span"), vec![]);
        mutator.append_children(body, &[inline_with_whitespace_and_block]);
        let whitespace = mutator.create_text_node("\n  ");
        mutator.append_children(inline_with_whitespace_and_block, &[whitespace]);
        let block_child = mutator.create_element(qual_name!("div"), vec![]);
        mutator.append_children(inline_with_whitespace_and_block, &[block_child]);

        let inline_with_text_and_block = mutator.create_element(qual_name!("span"), vec![]);
        mutator.append_children(body, &[inline_with_text_and_block]);
        let text = mutator.create_text_node("text");
        mutator.append_children(inline_with_text_and_block, &[text]);
        let block_child = mutator.create_element(qual_name!("div"), vec![]);
        mutator.append_children(inline_with_text_and_block, &[block_child]);

        // The nested span is itself laid out as a block box, so the outer span has
        // block-level content only. Chrome paints nothing for the outer span either.
        let inline_with_nested_block = mutator.create_element(qual_name!("span"), vec![]);
        mutator.append_children(body, &[inline_with_nested_block]);
        let nested_inline = mutator.create_element(qual_name!("span"), vec![]);
        mutator.append_children(inline_with_nested_block, &[nested_inline]);
        let block_child = mutator.create_element(qual_name!("div"), vec![]);
        mutator.append_children(nested_inline, &[block_child]);

        let inline_with_comment_and_block = mutator.create_element(qual_name!("span"), vec![]);
        mutator.append_children(body, &[inline_with_comment_and_block]);
        let comment = mutator.create_comment_node("comment");
        mutator.append_children(inline_with_comment_and_block, &[comment]);
        let block_child = mutator.create_element(qual_name!("div"), vec![]);
        mutator.append_children(inline_with_comment_and_block, &[block_child]);

        let inline_with_contents_text_and_block =
            mutator.create_element(qual_name!("span"), vec![]);
        mutator.append_children(body, &[inline_with_contents_text_and_block]);
        let contents = mutator.create_element(qual_name!("b"), vec![]);
        mutator.append_children(inline_with_contents_text_and_block, &[contents]);
        let text = mutator.create_text_node("text");
        mutator.append_children(contents, &[text]);
        let block_child = mutator.create_element(qual_name!("div"), vec![]);
        mutator.append_children(inline_with_contents_text_and_block, &[block_child]);

        let inline_with_text = mutator.create_element(qual_name!("span"), vec![]);
        mutator.append_children(body, &[inline_with_text]);
        let text = mutator.create_text_node("text");
        mutator.append_children(inline_with_text, &[text]);

        let empty_inline = mutator.create_element(qual_name!("span"), vec![]);
        mutator.append_children(body, &[empty_inline]);

        let block_with_block = mutator.create_element(qual_name!("div"), vec![]);
        mutator.append_children(body, &[block_with_block]);
        let nested_block = mutator.create_element(qual_name!("div"), vec![]);
        mutator.append_children(block_with_block, &[nested_block]);
        drop(mutator);

        doc.resolve(0.0);
        assert!(doc.nodes[inline_with_block].is_inline_with_only_block_children());
        assert!(doc.nodes[inline_with_whitespace_and_block].is_inline_with_only_block_children());
        assert!(!doc.nodes[inline_with_text_and_block].is_inline_with_only_block_children());
        assert!(doc.nodes[inline_with_nested_block].is_inline_with_only_block_children());
        assert!(doc.nodes[inline_with_comment_and_block].is_inline_with_only_block_children());
        assert!(
            !doc.nodes[inline_with_contents_text_and_block].is_inline_with_only_block_children()
        );
        assert!(!doc.nodes[inline_with_text].is_inline_with_only_block_children());
        assert!(!doc.nodes[empty_inline].is_inline_with_only_block_children());
        assert!(!doc.nodes[block_with_block].is_inline_with_only_block_children());
    }

    #[test]
    fn inline_with_only_block_children_follows_child_edits() {
        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        doc.add_user_agent_stylesheet(crate::UserAgentStylesheet::parse(
            "html, body, div { display: block }",
        ));
        let root_id = doc.root_node().id;
        let mut mutator = doc.mutate();
        let html = mutator.create_element(qual_name!("html"), vec![]);
        mutator.append_children(root_id, &[html]);
        let body = mutator.create_element(qual_name!("body"), vec![]);
        mutator.append_children(html, &[body]);
        let span = mutator.create_element(qual_name!("span"), vec![]);
        mutator.append_children(body, &[span]);
        let text = mutator.create_text_node("text");
        mutator.append_children(span, &[text]);
        let block_child = mutator.create_element(qual_name!("div"), vec![]);
        mutator.append_children(span, &[block_child]);
        drop(mutator);
        doc.resolve(0.0);
        assert!(!doc.nodes[span].is_inline_with_only_block_children());

        let mut mutator = doc.mutate();
        mutator.remove_and_drop_node(text);
        drop(mutator);
        doc.resolve(0.0);
        assert!(doc.nodes[span].is_inline_with_only_block_children());

        let mut mutator = doc.mutate();
        let inline_child = mutator.create_element(qual_name!("span"), vec![]);
        mutator.append_children(span, &[inline_child]);
        drop(mutator);
        doc.resolve(0.0);
        assert!(!doc.nodes[span].is_inline_with_only_block_children());
    }

    #[test]
    fn inline_with_only_block_children_follows_text_edits() {
        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        doc.add_user_agent_stylesheet(crate::UserAgentStylesheet::parse(
            "html, body, div { display: block }",
        ));
        let root_id = doc.root_node().id;
        let mut mutator = doc.mutate();
        let html = mutator.create_element(qual_name!("html"), vec![]);
        mutator.append_children(root_id, &[html]);
        let body = mutator.create_element(qual_name!("body"), vec![]);
        mutator.append_children(html, &[body]);
        let span = mutator.create_element(qual_name!("span"), vec![]);
        mutator.append_children(body, &[span]);
        let whitespace = mutator.create_text_node("\n  ");
        mutator.append_children(span, &[whitespace]);
        let block_child = mutator.create_element(qual_name!("div"), vec![]);
        mutator.append_children(span, &[block_child]);
        drop(mutator);
        doc.resolve(0.0);
        assert!(doc.nodes[span].is_inline_with_only_block_children());

        let mut mutator = doc.mutate();
        mutator.append_text_to_node(whitespace, "x").unwrap();
        drop(mutator);
        doc.resolve(0.0);
        assert!(!doc.nodes[span].is_inline_with_only_block_children());
    }

    #[test]
    fn inline_with_only_block_children_follows_contents_descendant_edits() {
        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        doc.add_user_agent_stylesheet(crate::UserAgentStylesheet::parse(
            "html, body, div { display: block } b { display: contents }",
        ));
        let root_id = doc.root_node().id;
        let mut mutator = doc.mutate();
        let html = mutator.create_element(qual_name!("html"), vec![]);
        mutator.append_children(root_id, &[html]);
        let body = mutator.create_element(qual_name!("body"), vec![]);
        mutator.append_children(html, &[body]);
        let span = mutator.create_element(qual_name!("span"), vec![]);
        mutator.append_children(body, &[span]);
        let contents = mutator.create_element(qual_name!("b"), vec![]);
        mutator.append_children(span, &[contents]);
        let block_in_contents = mutator.create_element(qual_name!("div"), vec![]);
        mutator.append_children(contents, &[block_in_contents]);
        let block_child = mutator.create_element(qual_name!("div"), vec![]);
        mutator.append_children(span, &[block_child]);
        drop(mutator);
        doc.resolve(0.0);
        assert!(doc.nodes[span].is_inline_with_only_block_children());

        let mut mutator = doc.mutate();
        let text = mutator.create_text_node("text");
        mutator.append_children(contents, &[text]);
        drop(mutator);
        doc.resolve(0.0);
        assert!(!doc.nodes[span].is_inline_with_only_block_children());
    }
}

#[cfg(all(test, feature = "system-fonts", not(target_arch = "wasm32")))]
mod font_face_override_tests {
    use super::*;
    use crate::net::{FontFaceOverrides, Resource, ResourceLoadResponse};
    use parley::fontique::{GenericFamily, QueryFamily, QueryFont, QueryStatus};

    /// Regression-pin for the `@font-face` descriptor-honouring fix.
    ///
    /// The bug was that `Resource::Font` carried only the raw font bytes,
    /// so `load_resource` registered fonts with `info_override = None` and
    /// parley fell back to the TTF's internal `name` table. After the fix,
    /// `Resource::Font` carries `FontFaceOverrides` and `load_resource`
    /// builds a `FontInfoOverride` from them — meaning a CSS-declared
    /// `font-family` alias wins over the file's own metadata.
    ///
    /// We drive `load_resource` directly with a fabricated response rather
    /// than go through HTML parsing → `fetch_font_face`, because the
    /// downstream HTML parser lives in `pageframe-html` (would be a circular
    /// crate dependency). The mapping from `@font-face` descriptors into
    /// `FontFaceOverrides` is covered by the unit tests in `net.rs`; this
    /// test pins the load-side of the pipeline.
    #[test]
    fn font_face_overrides_alias_family_name() {
        const ALIAS: &str = "AliasedFamily";

        let mut document = BaseDocument::new(DocumentConfig::default());

        // Sanity: the alias name is not registered before we feed the font.
        assert!(
            document
                .font_ctx
                .lock()
                .expect("font_ctx mutex poisoned")
                .collection
                .family_id(ALIAS)
                .is_none(),
            "alias must not exist before registration",
        );

        let font_bytes = {
            let mut ctx = parley::FontContext::new();
            let mut query = ctx.collection.query(&mut ctx.source_cache);
            query.set_families([QueryFamily::Generic(GenericFamily::SansSerif)]);
            let mut bytes = None;
            query.matches_with(|font: &QueryFont| {
                bytes = Some(pageframe_traits::net::Bytes::copy_from_slice(
                    font.blob.as_ref(),
                ));
                QueryStatus::Stop
            });
            bytes.expect("a system sans-serif font is available")
        };

        let response = ResourceLoadResponse {
            request_id: 0,
            node_id: None,
            resolved_url: Some(String::from("test://aliased-family")),
            result: Ok(Resource::Font(
                font_bytes,
                FontFaceOverrides {
                    family_name: Some(String::from(ALIAS)),
                    weight: Some(800.0),
                    style: Some(parley::fontique::FontStyle::Italic),
                },
            )),
        };
        document.load_resource(response);

        // The override must have taken effect: parley's `Collection` now
        // resolves the CSS-declared alias to a registered family.
        let resolved_name = {
            let mut ctx = document.font_ctx.lock().expect("font_ctx mutex poisoned");
            let family_id = ctx
                .collection
                .family_id(ALIAS)
                .expect("CSS-declared family name should be registered as a family alias");
            ctx.collection
                .family_name(family_id)
                .expect("family id should resolve back to a name")
                .to_owned()
        };
        assert_eq!(
            resolved_name, ALIAS,
            "registered family should report the CSS-declared name, \
             not the font file's internal `name` table entry",
        );
    }
}

#[cfg(test)]
mod style_image_message_tests {
    use super::*;
    use crate::net::{Resource, ResourceLoadResponse};

    fn response(request_id: usize, url: &str, resource: Resource) -> DocumentEvent {
        DocumentEvent::ResourceLoad(ResourceLoadResponse {
            request_id,
            node_id: None,
            resolved_url: Some(String::from(url)),
            result: Ok(resource),
        })
    }

    #[test]
    fn style_images_apply_and_other_messages_wait() {
        let mut doc = BaseDocument::new(DocumentConfig::default());
        let pixel = || Arc::new(vec![0, 0, 0, 255]);
        for message in [
            response(
                1,
                "test://img",
                Resource::Image(ImageType::Image, 1, 1, pixel()),
            ),
            response(
                2,
                "test://bg",
                Resource::Image(ImageType::Background(0), 1, 1, pixel()),
            ),
            response(3, "test://none", Resource::None),
            response(
                4,
                "test://mask",
                Resource::Image(ImageType::Mask(0), 1, 1, pixel()),
            ),
        ] {
            doc.tx.send(message).unwrap();
        }

        doc.handle_style_image_messages();

        assert!(doc.image_cache.contains_key("test://bg"));
        assert!(doc.image_cache.contains_key("test://mask"));
        assert!(!doc.image_cache.contains_key("test://img"));
        let waiting: Vec<usize> = std::iter::from_fn(|| doc.rx.as_ref().unwrap().try_recv().ok())
            .map(|message| match message {
                DocumentEvent::ResourceLoad(response) => response.request_id,
                DocumentEvent::NavigateIframe { .. } => usize::MAX,
            })
            .collect();
        assert_eq!(waiting, [1, 3]);
    }

    #[test]
    fn has_changes_tracks_mutations_and_clears_after_accessibility_build() {
        let mut doc = BaseDocument::new(DocumentConfig::default());
        assert!(
            doc.has_changes(),
            "document should report changes after root creation",
        );

        #[cfg(feature = "accessibility")]
        {
            let _ = doc.build_accessibility_tree();
            assert!(
                !doc.has_changes(),
                "building the accessibility tree should clear dirty state",
            );
            let _ = doc.create_text_node("hello");
            assert!(
                doc.has_changes(),
                "creating a node should mark the document dirty again",
            );
        }
    }

    #[cfg(all(feature = "system-fonts", not(target_arch = "wasm32")))]
    #[test]
    fn shared_font_context_isolates_document_font_faces() {
        use crate::net::FontFaceOverrides;
        use parley::fontique::{GenericFamily, QueryFamily, QueryFont, QueryStatus};

        const ALIAS: &str = "DocOnlyIsolatedFont";
        let mut doc_a = BaseDocument::new(DocumentConfig::default());
        let doc_b = BaseDocument::new(DocumentConfig::default());

        let mut font_bytes = None;
        {
            let mut guard = doc_a.font_ctx.lock().expect("font_ctx mutex poisoned");
            let ctx = &mut *guard;
            let mut query = ctx.collection.query(&mut ctx.source_cache);
            query.set_families([QueryFamily::Generic(GenericFamily::SansSerif)]);
            query.matches_with(|font: &QueryFont| {
                font_bytes = Some(pageframe_traits::net::Bytes::copy_from_slice(
                    font.blob.as_ref(),
                ));
                QueryStatus::Stop
            });
            drop(query);
            drop(guard);
        }
        let font_bytes = font_bytes.expect("a system sans-serif font is available");

        doc_a.register_loaded_font(
            font_bytes,
            &FontFaceOverrides {
                family_name: Some(String::from(ALIAS)),
                weight: None,
                style: None,
            },
        );

        assert!(
            doc_a
                .font_ctx
                .lock()
                .expect("font_ctx mutex poisoned")
                .collection
                .family_id(ALIAS)
                .is_some(),
            "document A should see its registered @font-face",
        );
        assert!(
            doc_b
                .font_ctx
                .lock()
                .expect("font_ctx mutex poisoned")
                .collection
                .family_id(ALIAS)
                .is_none(),
            "document B must not observe @font-face registered in document A",
        );
    }

    #[test]
    fn display_none_evicts_layout_and_paint_state_and_recovers() {
        use crate::{Attribute, qual_name};
        use pageframe_traits::shell::ColorScheme;

        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        let root_id = doc.root_node().id;
        let style_attr = |value: &str| Attribute {
            name: qual_name!("style"),
            value: value.to_string(),
        };

        let mut mutator = doc.mutate();
        let html = mutator.create_element(qual_name!("html"), vec![]);
        let body = mutator.create_element(qual_name!("body"), vec![style_attr("margin:0")]);
        let panel = mutator.create_element(
            qual_name!("div"),
            vec![style_attr(
                "display:block;width:200px;height:100px;position:relative;z-index:1",
            )],
        );
        let child =
            mutator.create_element(qual_name!("p"), vec![style_attr("display:block;margin:0")]);
        let text = mutator.create_text_node("hello world");
        mutator.append_children(child, &[text]);
        mutator.append_children(panel, &[child]);
        mutator.append_children(body, &[panel]);
        mutator.append_children(html, &[body]);
        mutator.append_children(root_id, &[html]);
        drop(mutator);

        doc.resolve(0.0);
        assert!(
            doc.nodes[panel]
                .element_data()
                .expect("panel")
                .layout_data
                .is_some()
        );
        assert!(doc.nodes[panel].stacking_context().is_some());
        assert!(
            doc.nodes[child]
                .element_data()
                .expect("child")
                .inline_layout_data
                .is_some()
        );

        doc.mutate().set_attribute(
            panel,
            qual_name!("style"),
            "display:none;width:200px;height:100px;position:relative;z-index:1",
        );
        doc.resolve(0.0);

        let panel_el = doc.nodes[panel].element_data().expect("panel");
        assert!(panel_el.layout_data.is_none());
        assert!(panel_el.inline_layout_data.is_none());
        assert!(panel_el.box_tree.is_none());
        let child_el = doc.nodes[child].element_data().expect("child");
        assert!(child_el.layout_data.is_none());
        assert!(child_el.inline_layout_data.is_none());
        assert!(child_el.box_tree.is_none());
        assert_eq!(doc.resolved_style_value(panel, "display"), "none");

        doc.mutate().set_attribute(
            panel,
            qual_name!("style"),
            "display:block;width:200px;height:100px;position:relative;z-index:1",
        );
        doc.resolve(0.0);

        assert!(
            (doc.nodes[panel].final_layout().size.width - 200.0).abs() < 1e-3,
            "re-shown panel should lay out at 200px width",
        );
        assert!(doc.nodes[panel].stacking_context().is_some());
        assert!(
            doc.nodes[child]
                .element_data()
                .expect("child")
                .inline_layout_data
                .is_some()
        );
    }

    #[test]
    fn clean_resolve_fast_path_skips_relayout_and_invalidates_on_mutations() {
        use crate::{Attribute, qual_name};
        use pageframe_traits::shell::ColorScheme;

        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        let root_id = doc.root_node().id;
        let style_attr = |value: &str| Attribute {
            name: qual_name!("style"),
            value: value.to_string(),
        };

        let box_id = {
            let mut mutator = doc.mutate();
            mutator.set_bulk_parse(true);
            let html = mutator.create_element(qual_name!("html"), vec![]);
            let body = mutator.create_element(qual_name!("body"), vec![style_attr("margin:0")]);
            let box_el = mutator.create_element(
                qual_name!("div"),
                vec![style_attr("display:block;width:100px;height:40px")],
            );
            mutator.append_children(body, &[box_el]);
            mutator.append_children(html, &[body]);
            mutator.append_children(root_id, &[html]);
            mutator.set_bulk_parse(false);
            box_el
        };

        doc.resolve(0.0);
        assert!((doc.nodes[box_id].final_layout().size.height - 40.0).abs() < 1e-3);
        let gen_after_initial = doc.nodes.geometry_generation();

        doc.resolve(0.0);
        doc.resolve(0.0);
        assert_eq!(doc.nodes.geometry_generation(), gen_after_initial);

        doc.mutate().set_attribute(
            box_id,
            qual_name!("style"),
            "display:block;width:100px;height:120px",
        );
        doc.resolve(0.0);
        assert!(doc.nodes.geometry_generation() > gen_after_initial);
        assert!((doc.nodes[box_id].final_layout().size.height - 120.0).abs() < 1e-3);

        let gen_after_style = doc.nodes.geometry_generation();
        doc.resolve(0.0);
        assert_eq!(doc.nodes.geometry_generation(), gen_after_style);

        doc.set_viewport(Viewport::new(600, 400, 1.0, ColorScheme::Light));
        doc.resolve(0.0);
        assert!(doc.nodes.geometry_generation() > gen_after_style);
    }

    #[test]
    fn snapshot_node_impl_tracks_only_mutated_attribute_flags_and_merges() {
        use crate::{Attribute, qual_name};
        use pageframe_traits::shell::ColorScheme;

        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(200, 200, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        let root_id = doc.root_node().id;
        let attr = |name: LocalName, value: &str| Attribute {
            name: crate::QualName::new(None, markup5ever::ns!(), name),
            value: value.to_string(),
        };

        let target_id = {
            let mut mutator = doc.mutate();
            let html = mutator.create_element(qual_name!("html"), vec![]);
            let body = mutator.create_element(qual_name!("body"), vec![]);
            let elem = mutator.create_element(
                qual_name!("div"),
                vec![
                    attr(local_name!("id"), "box"),
                    attr(local_name!("class"), "one"),
                    attr(LocalName::from("data-a"), "1"),
                    attr(LocalName::from("data-b"), "2"),
                ],
            );
            mutator.append_children(body, &[elem]);
            mutator.append_children(html, &[body]);
            mutator.append_children(root_id, &[html]);
            elem
        };

        doc.resolve(0.0);

        let opaque = TNode::opaque(&&doc.nodes[target_id]);
        doc.snapshot_node(target_id, &LocalName::from("data-a"));
        {
            let snap = (*doc.snapshots).get(&opaque).expect("snapshot created");
            assert!(!snap.id_changed);
            assert!(!snap.class_changed);
            assert!(snap.other_attributes_changed);
            assert_eq!(snap.changed_attrs.len(), 1);
            assert_eq!(snap.changed_attrs[0].0, LocalName::from("data-a"));
        }

        doc.resolve(0.0);
        assert!(doc.snapshots.is_empty());

        doc.snapshot_node(target_id, &local_name!("class"));
        {
            let snap = (*doc.snapshots)
                .get(&opaque)
                .expect("class snapshot created");
            assert!(!snap.id_changed);
            assert!(snap.class_changed);
            assert!(!snap.other_attributes_changed);
            assert_eq!(snap.changed_attrs.len(), 1);
        }

        doc.snapshot_node(target_id, &local_name!("id"));
        {
            let snap = (*doc.snapshots).get(&opaque).expect("merged snapshot");
            assert!(snap.id_changed);
            assert!(snap.class_changed);
            assert!(!snap.other_attributes_changed);
            assert_eq!(snap.changed_attrs.len(), 2);
        }

        doc.snapshot_node(target_id, &LocalName::from("data-b"));
        {
            let snap = (*doc.snapshots)
                .get(&opaque)
                .expect("merged snapshot with other");
            assert!(snap.id_changed);
            assert!(snap.class_changed);
            assert!(snap.other_attributes_changed);
            assert_eq!(snap.changed_attrs.len(), 3);
        }
    }

    #[test]
    fn static_canvas_does_not_spin_is_animating() {
        use crate::qual_name;
        use pageframe_traits::shell::ColorScheme;

        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(200, 200, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        let root_id = doc.root_node().id;
        let canvas_id = {
            let mut mutator = doc.mutate();
            let html = mutator.create_element(qual_name!("html"), vec![]);
            let body = mutator.create_element(qual_name!("body"), vec![]);
            let canvas = mutator.create_element(qual_name!("canvas"), vec![]);
            mutator.append_children(body, &[canvas]);
            mutator.append_children(html, &[body]);
            mutator.append_children(root_id, &[html]);
            canvas
        };

        doc.resolve(0.0);
        assert!(
            !doc.is_animating(),
            "static <canvas> without custom paint source should not animate continuously"
        );

        let mut surface = crate::canvas::Canvas2D::new(16, 16);
        surface.fill_rect(0.0, 0.0, 16.0, 16.0);
        crate::canvas::present(&mut doc, canvas_id, &surface);
        assert!(
            doc.is_animating(),
            "newly presented <canvas> frame should mark animating until resolved"
        );

        doc.resolve(0.0);
        assert!(
            !doc.is_animating(),
            "static <canvas> should stop animating after its frame is resolved"
        );

        doc.mutate()
            .set_attribute(canvas_id, qual_name!("src"), "not-an-id");
        doc.resolve(0.0);
        assert!(!doc.is_animating());

        doc.mutate()
            .set_attribute(canvas_id, qual_name!("src"), "42");
        doc.resolve(0.0);
        assert!(doc.is_animating());

        doc.mutate().clear_attribute(canvas_id, qual_name!("src"));
        doc.resolve(0.0);
        assert!(!doc.is_animating());
    }
}
