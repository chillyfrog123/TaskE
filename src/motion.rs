//! Measure the same item before and after a deliberate reorder. Ordinary
//! refreshes, scrolling and resizing must never start a transition.
use gpui::*;
use std::time::Instant;

struct Position {
    epoch: u64,
    target: Point<Pixels>,
    from: Point<Pixels>,
    started: Instant,
}

pub(crate) struct Slide {
    id: ElementId,
    epoch: u64,
    child: AnyElement,
}
pub(crate) fn slide(id: impl Into<ElementId>, epoch: u64, child: impl IntoElement) -> Slide {
    Slide {
        id: id.into(),
        epoch,
        child: child.into_any_element(),
    }
}
impl Element for Slide {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }
    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let now = Instant::now();
        let target = bounds.origin;
        window.with_element_state(id.unwrap(), |state: Option<Position>, window| {
            let mut pos = state.unwrap_or(Position {
                epoch: self.epoch,
                target,
                from: target,
                started: now,
            });
            if pos.epoch != self.epoch {
                pos.from = pos.target;
                pos.started = now;
                pos.epoch = self.epoch;
            } else if pos.target != target {
                pos.from = target;
            }
            pos.target = target;
            let t = (now.duration_since(pos.started).as_secs_f32() / 0.245).min(1.);
            let mut delta = Point::default();
            if pos.from != target && t < 1. && !cx.reduce_motion() {
                // Fast glide, slight overshoot, then settle.
                let remaining = (1. - t).powi(2) * (1. - 1.65 * t);
                delta = (pos.from - target) * remaining;
                window.request_animation_frame();
            } else {
                pos.from = target;
            }
            window.with_element_offset(delta, |win| {
                self.child.prepaint(win, cx);
            });
            ((), pos)
        });
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}
