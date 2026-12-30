use crate::{Bounds, DevicePixels, Point, Scene, Size};
use smallvec::SmallVec;

#[doc = "Whether this process opted in to compositor targets at window creation."]
pub fn system_layers_enabled() -> bool {
    std::env::var_os("LOOM_SYSTEM_LAYERS").is_some_and(|value| value == "1")
}

#[doc = "A content identity scoped to one window."]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct SystemLayerId(pub u64);

#[doc = "Content coordinates are local to the target. Position locates the crop origin in the window."]
#[derive(Clone, Debug, PartialEq)]
#[expect(missing_docs)]
pub struct SystemLayer {
    pub id: SystemLayerId,
    pub size: Size<DevicePixels>,
    pub revision: u64,
    pub damage: SmallVec<[Bounds<DevicePixels>; 1]>,
    pub crop: Bounds<DevicePixels>,
    pub position: Point<DevicePixels>,
    pub opacity: f32,
    pub clip: Bounds<DevicePixels>,
    pub opaque: bool,
}

#[doc = "A native target reserved by the window for the next presentation."]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LayerTarget {
    #[doc = "Record content for the new revision."]
    Draw,
    #[doc = "The target still holds this revision at this size."]
    Reuse,
}

#[doc = "One input-free surface above the window. Absent content keeps the previous pixels."]
pub struct SystemLayerFrame {
    #[doc = "Geometry and revision for this presentation."]
    pub layer: SystemLayer,
    #[doc = "Target-local drawing, using the same atlas as the window."]
    pub content: Option<Box<Scene>>,
}
