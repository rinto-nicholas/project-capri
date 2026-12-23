use crate::roaming::ScreenRect;

/// Active interactive bounding regions for Capri and her optional chat popover.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HitRegions {
    pub avatar: ScreenRect,
    pub popover: Option<ScreenRect>,
}

impl HitRegions {
    pub fn contains_point(&self, px: f64, py: f64) -> bool {
        if self.avatar.contains(px, py) {
            return true;
        }
        if let Some(ref pop) = self.popover {
            if pop.contains(px, py) {
                return true;
            }
        }
        false
    }
}
