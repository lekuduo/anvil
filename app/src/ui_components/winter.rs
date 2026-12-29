//! The winter dress of the agent input: frost in its corners, snow on top of it and in the air.
use std::f32::consts::TAU;
use std::sync::LazyLock;
use std::time::Duration;

use chrono::{Datelike, NaiveDate};
use instant::Instant;
use pathfinder_color::ColorU;
use warpui::assets::asset_cache::AssetSource;
use warpui::elements::{CacheOption, CornerRadius, Image, Point, Radius, SelectableElement};
use warpui::event::DispatchedEvent;
use warpui::geometry::rect::RectF;
use warpui::geometry::vector::{Vector2F, vec2f};
use warpui::scene::ClipBounds;
use warpui::{
    AfterLayoutContext, AppContext, Element, EventContext, LayoutContext, PaintContext,
    SizeConstraint,
};

const FRAME_INTERVAL: Duration = Duration::from_millis(33);

const SNOW: ColorU = ColorU {
    r: 226,
    g: 236,
    b: 248,
    a: 235,
};
const SNOW_COLUMN_WIDTH: f32 = 2.;
/// How far in from its ends the lying snow reaches its full depth.
const SNOW_TAPER: f32 = 28.;

/// How far above the input flakes appear.
const SKY_HEIGHT: f32 = 170.;
const SKY_WIDTH_PER_FLAKE: f32 = 26.;
const MAX_FLAKES: usize = 48;

/// Shared by every input, so that none restarts its snowfall when it is drawn anew.
static STARTED: LazyLock<Instant> = LazyLock::new(Instant::now);

pub(crate) fn is_season(today: NaiveDate) -> bool {
    matches!(today.month(), 12 | 1 | 2)
}

#[derive(Clone, Copy)]
enum Corner {
    TopRight,
    BottomRight,
    BottomLeft,
}

/// One corner's frost, drawn from a picture that fades out away from that corner.
struct Patch {
    corner: Corner,
    natural_size: Vector2F,
    image: Box<dyn Element>,
}

impl Patch {
    fn new(corner: Corner, path: &'static str, natural_size: Vector2F, corner_radius: f32) -> Self {
        let radius = Radius::Pixels(corner_radius);
        let rounding = match corner {
            Corner::TopRight => CornerRadius::with_top_right(radius),
            Corner::BottomRight => CornerRadius::with_bottom_right(radius),
            Corner::BottomLeft => CornerRadius::with_bottom_left(radius),
        };
        Self {
            corner,
            natural_size,
            image: Image::new(AssetSource::Bundled { path }, CacheOption::Original)
                .stretch()
                .with_corner_radius(rounding)
                .finish(),
        }
    }

    fn origin_in(&self, origin: Vector2F, size: Vector2F) -> Vector2F {
        let own = self.image.size().unwrap_or_default();
        let (right, bottom) = (size.x() - own.x(), size.y() - own.y());
        origin
            + match self.corner {
                Corner::TopRight => vec2f(right, 0.),
                Corner::BottomRight => vec2f(right, bottom),
                Corner::BottomLeft => vec2f(0., bottom),
            }
    }
}

/// Draws frost behind `child`, in the corners of the box it fills.
pub(crate) struct Frost {
    child: Box<dyn Element>,
    patches: Vec<Patch>,
    size: Option<Vector2F>,
    origin: Option<Point>,
}

impl Frost {
    pub(crate) fn new(child: Box<dyn Element>, corner_radius: f32) -> Self {
        Self {
            child,
            patches: vec![
                Patch::new(
                    Corner::TopRight,
                    "bundled/png/frost_top_right.png",
                    vec2f(260., 110.),
                    corner_radius,
                ),
                Patch::new(
                    Corner::BottomRight,
                    "bundled/png/frost_bottom_right.png",
                    vec2f(180., 75.),
                    corner_radius,
                ),
                Patch::new(
                    Corner::BottomLeft,
                    "bundled/png/frost_bottom_left.png",
                    vec2f(160., 80.),
                    corner_radius,
                ),
            ],
            size: None,
            origin: None,
        }
    }
}

impl Element for Frost {
    fn layout(
        &mut self,
        constraint: SizeConstraint,
        ctx: &mut LayoutContext,
        app: &AppContext,
    ) -> Vector2F {
        let size = self.child.layout(constraint, ctx, app);
        for patch in &mut self.patches {
            let patch_size = patch.natural_size.min(size);
            patch
                .image
                .layout(SizeConstraint::strict(patch_size), ctx, app);
        }
        self.size = Some(size);
        size
    }

    fn after_layout(&mut self, ctx: &mut AfterLayoutContext, app: &AppContext) {
        for patch in &mut self.patches {
            patch.image.after_layout(ctx, app);
        }
        self.child.after_layout(ctx, app);
    }

    fn paint(&mut self, origin: Vector2F, ctx: &mut PaintContext, app: &AppContext) {
        self.origin = Some(Point::from_vec2f(origin, ctx.scene.z_index()));
        if let Some(size) = self.size {
            for patch in &mut self.patches {
                let patch_origin = patch.origin_in(origin, size);
                patch.image.paint(patch_origin, ctx, app);
            }
        }
        self.child.paint(origin, ctx, app);
    }

    fn size(&self) -> Option<Vector2F> {
        self.size
    }

    fn origin(&self) -> Option<Point> {
        self.origin
    }

    fn dispatch_event(
        &mut self,
        event: &DispatchedEvent,
        ctx: &mut EventContext,
        app: &AppContext,
    ) -> bool {
        self.child.dispatch_event(event, ctx, app)
    }

    fn as_selectable_element(&self) -> Option<&dyn SelectableElement> {
        self.child.as_selectable_element()
    }
}

/// Lays snow along the top of `child`, and lets more fall onto it.
pub(crate) struct Snow {
    child: Box<dyn Element>,
    corner_radius: f32,
    is_falling: bool,
    size: Option<Vector2F>,
    origin: Option<Point>,
}

impl Snow {
    /// Falling snow is redrawn many times a second, so `is_falling` is best kept to when something
    /// else on screen is moving too.
    pub(crate) fn new(child: Box<dyn Element>, corner_radius: f32, is_falling: bool) -> Self {
        Self {
            child,
            corner_radius,
            is_falling,
            size: None,
            origin: None,
        }
    }

    fn paint_lying_snow(&self, origin: Vector2F, width: f32, ctx: &mut PaintContext) {
        let columns = (width / SNOW_COLUMN_WIDTH) as usize;
        for column in 0..columns {
            let x = column as f32 * SNOW_COLUMN_WIDTH;
            let depth = snow_depth(x, width);
            if depth < 0.5 {
                continue;
            }
            let surface = origin.y() + corner_drop(x, width, self.corner_radius);
            ctx.scene
                .draw_rect_without_hit_recording(RectF::new(
                    vec2f(origin.x() + x, surface - depth),
                    vec2f(SNOW_COLUMN_WIDTH, depth + 1.),
                ))
                .with_background(SNOW);
        }
    }

    fn paint_falling_snow(&self, origin: Vector2F, width: f32, ctx: &mut PaintContext) {
        let elapsed = STARTED.elapsed().as_secs_f32();
        let sky = RectF::new(origin - vec2f(0., SKY_HEIGHT), vec2f(width, SKY_HEIGHT));
        // Above whatever the conversation has drawn there already.
        ctx.scene
            .start_layer(ClipBounds::BoundedByActiveLayerAnd(sky));
        let flakes = ((width / SKY_WIDTH_PER_FLAKE) as usize).min(MAX_FLAKES);
        for index in 0..flakes {
            let flake = Flake::nth(index);
            let position = flake.position(elapsed, width);
            let opacity = flake.opacity * (position.y() / SKY_HEIGHT / 0.4).min(1.);
            ctx.scene
                .draw_rect_without_hit_recording(RectF::new(
                    sky.origin() + position,
                    vec2f(flake.diameter, flake.diameter),
                ))
                .with_background(ColorU::new(255, 255, 255, (opacity * 255.).round() as u8))
                .with_corner_radius(CornerRadius::with_all(Radius::Percentage(50.)));
        }
        ctx.scene.stop_layer();
    }
}

/// How deep the snow lies `x` along an edge `width` long: uneven, and running out at both ends.
fn snow_depth(x: f32, width: f32) -> f32 {
    let uneven =
        3. + 1.1 * (x * 0.045 + 1.3).sin() + 0.7 * (x * 0.11).sin() + 0.4 * (x * 0.27).sin();
    let from_end = x.min(width - x).max(0.);
    uneven * (from_end / SNOW_TAPER).min(1.)
}

/// How far a box's rounded top edge has dropped `x` along it.
fn corner_drop(x: f32, width: f32, radius: f32) -> f32 {
    let into_corner = radius - x.min(width - x).max(0.);
    if into_corner <= 0. {
        return 0.;
    }
    radius - (radius * radius - into_corner * into_corner).max(0.).sqrt()
}

struct Flake {
    /// Where it falls, as a share of the width.
    x: f32,
    /// How far down it is to begin with, as a share of the height.
    head_start: f32,
    /// In pixels a second.
    speed: f32,
    diameter: f32,
    sway: f32,
    sway_rate: f32,
    opacity: f32,
}

impl Flake {
    fn nth(index: usize) -> Self {
        let pick = |property: u32, from: f32, to: f32| {
            from + (to - from) * scatter(index as u32 * 7 + property)
        };
        Self {
            x: pick(0, 0., 1.),
            head_start: pick(1, 0., 1.),
            speed: pick(2, 9., 24.),
            diameter: pick(3, 1., 2.8),
            sway: pick(4, 3., 12.),
            sway_rate: pick(5, 0.4, 1.2),
            opacity: pick(6, 0.35, 0.95),
        }
    }

    fn position(&self, elapsed: f32, width: f32) -> Vector2F {
        let fallen = (self.head_start + elapsed * self.speed / SKY_HEIGHT).fract();
        let sway = self.sway * (elapsed * self.sway_rate + self.head_start * TAU).sin();
        vec2f(
            (self.x * width + sway).clamp(0., (width - self.diameter).max(0.)),
            fallen * SKY_HEIGHT,
        )
    }
}

/// A number from 0 to 1 that is always the same for `seed`, and unlike its neighbors'.
fn scatter(seed: u32) -> f32 {
    let mut bits = seed.wrapping_add(1).wrapping_mul(0x9E37_79B1);
    bits ^= bits >> 15;
    bits = bits.wrapping_mul(0x85EB_CA77);
    bits ^= bits >> 13;
    (bits >> 8) as f32 / (1u32 << 24) as f32
}

impl Element for Snow {
    fn layout(
        &mut self,
        constraint: SizeConstraint,
        ctx: &mut LayoutContext,
        app: &AppContext,
    ) -> Vector2F {
        let size = self.child.layout(constraint, ctx, app);
        self.size = Some(size);
        size
    }

    fn after_layout(&mut self, ctx: &mut AfterLayoutContext, app: &AppContext) {
        self.child.after_layout(ctx, app);
    }

    fn paint(&mut self, origin: Vector2F, ctx: &mut PaintContext, app: &AppContext) {
        self.origin = Some(Point::from_vec2f(origin, ctx.scene.z_index()));
        self.child.paint(origin, ctx, app);
        let Some(size) = self.size else {
            return;
        };
        self.paint_lying_snow(origin, size.x(), ctx);
        if self.is_falling {
            self.paint_falling_snow(origin, size.x(), ctx);
            ctx.repaint_after(FRAME_INTERVAL);
        }
    }

    fn size(&self) -> Option<Vector2F> {
        self.size
    }

    fn origin(&self) -> Option<Point> {
        self.origin
    }

    fn dispatch_event(
        &mut self,
        event: &DispatchedEvent,
        ctx: &mut EventContext,
        app: &AppContext,
    ) -> bool {
        self.child.dispatch_event(event, ctx, app)
    }

    fn as_selectable_element(&self) -> Option<&dyn SelectableElement> {
        self.child.as_selectable_element()
    }
}

#[cfg(test)]
#[path = "winter_tests.rs"]
mod tests;
