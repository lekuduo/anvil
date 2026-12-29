//! A band of color that flows along the edge of the place an agent is working in.
use std::f32::consts::{FRAC_PI_2, PI};
use std::sync::LazyLock;
use std::time::Duration;

use instant::Instant;
use pathfinder_color::ColorU;
use warpui::elements::{CornerRadius, DropShadow, Fill, Point, Radius, SelectableElement};
use warpui::event::DispatchedEvent;
use warpui::geometry::rect::RectF;
use warpui::geometry::vector::{Vector2F, vec2f};
use warpui::{
    AfterLayoutContext, AppContext, Element, EventContext, LayoutContext, PaintContext,
    SizeConstraint,
};

const FRAME_INTERVAL: Duration = Duration::from_millis(33);

/// The border of the boxes glows run along, which lies just outside the element inside them.
const BORDER_WIDTH: f32 = 1.;
const LINE_WIDTH: f32 = 2.;

const PALETTE: [(u8, u8, u8); 6] = [
    (66, 133, 244),
    (155, 114, 203),
    (234, 67, 53),
    (250, 123, 23),
    (251, 188, 4),
    (52, 168, 83),
];

/// Shared by every glow, so that those on screen together move together.
static STARTED: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Where a glow runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GlowPath {
    /// Clockwise around the whole box, without end.
    Around,
    /// Along the bottom edge from left to right, over and over.
    BottomEdge,
}

/// Draws the glow behind `child`, in front of whatever `child` is placed on.
pub(crate) struct RunningGlow {
    child: Box<dyn Element>,
    path: GlowPath,
    corner_radius: f32,
    size: Option<Vector2F>,
    origin: Option<Point>,
}

impl RunningGlow {
    /// `corner_radius` is that of the box whose edge the glow runs along.
    pub(crate) fn new(child: Box<dyn Element>, path: GlowPath, corner_radius: f32) -> Self {
        Self {
            child,
            path,
            corner_radius,
            size: None,
            origin: None,
        }
    }

    fn paint_glow(&self, origin: Vector2F, size: Vector2F, ctx: &mut PaintContext) {
        let elapsed = STARTED.elapsed().as_secs_f64();
        match self.path {
            GlowPath::Around => {
                // Along the middle of the border.
                let half_border = BORDER_WIDTH / 2.;
                let outline = Outline::new(
                    RectF::new(
                        origin - vec2f(half_border, half_border),
                        size + vec2f(BORDER_WIDTH, BORDER_WIDTH),
                    ),
                    self.corner_radius,
                );
                outline.paint_band(&outline.band_at(elapsed), ctx);
            }
            GlowPath::BottomEdge => {
                let edge_width = size.x() - 2. * self.corner_radius;
                if edge_width > 0. {
                    let phase = (elapsed / BOTTOM_EDGE_PERIOD).fract() as f32;
                    paint_bottom_edge(
                        vec2f(origin.x() + self.corner_radius, origin.y()),
                        vec2f(edge_width, size.y()),
                        &Band::crossing(phase, edge_width),
                        ctx,
                    );
                }
            }
        }
    }
}

/// The stretch of a path that is lit, in the distance along it.
struct Band {
    start: f32,
    length: f32,
}

impl Band {
    /// The band as it crosses an edge, from fully off one end to fully off the other.
    fn crossing(phase: f32, edge_width: f32) -> Self {
        let length = (edge_width * 0.55).clamp(140., 420.);
        Self {
            start: phase * (edge_width + length) - length,
            length,
        }
    }

    fn end(&self) -> f32 {
        self.start + self.length
    }

    /// The color at `distance` along the path, fading out towards both ends of the band.
    fn color_at(&self, distance: f32, opacity: f32) -> ColorU {
        let position = ((distance - self.start) / self.length).clamp(0., 1.);
        let scaled = position * (PALETTE.len() - 1) as f32;
        let index = (scaled as usize).min(PALETTE.len() - 2);
        let (from, to) = (PALETTE[index], PALETTE[index + 1]);
        let mix = scaled - index as f32;
        let channel = |from: u8, to: u8| {
            (f32::from(from) + (f32::from(to) - f32::from(from)) * mix).round() as u8
        };
        let alpha = (position * PI).sin().max(0.) * opacity;
        ColorU::new(
            channel(from.0, to.0),
            channel(from.1, to.1),
            channel(from.2, to.2),
            (alpha * 255.).round() as u8,
        )
    }
}

/// How fast the band travels around a box, in pixels a second.
const AROUND_SPEED: f64 = 420.;
/// The least time a lap takes, so that the band does not spin around a small box.
const MIN_LAP_SECONDS: f64 = 3.2;
const STRAIGHT_STEP: f32 = 12.;
const ARC_STEP: f32 = 0.7;
/// The halo is made of soft patches this far apart, close enough to run into each other.
const HALO_STEP: f32 = 4.;
const HALO_BLUR: f32 = 5.;

/// A piece of a rounded box's outline, given clockwise.
#[derive(Clone, Copy, Debug)]
enum Piece {
    Straight {
        from: Vector2F,
        direction: Vector2F,
        length: f32,
    },
    /// A quarter circle, from `start_angle` on.
    Arc {
        center: Vector2F,
        radius: f32,
        start_angle: f32,
    },
}

impl Piece {
    fn length(&self) -> f32 {
        match self {
            Self::Straight { length, .. } => *length,
            Self::Arc { radius, .. } => radius * FRAC_PI_2,
        }
    }

    fn point_at(&self, distance: f32) -> Vector2F {
        match self {
            Self::Straight {
                from, direction, ..
            } => *from + *direction * distance,
            Self::Arc {
                center,
                radius,
                start_angle,
            } => {
                let angle = start_angle + distance / radius;
                *center + vec2f(angle.cos(), angle.sin()) * *radius
            }
        }
    }
}

/// The lit part of a piece.
struct Lit {
    piece: Piece,
    /// The distances along the piece it runs between.
    from: f32,
    to: f32,
    /// Where on the band's own path the piece begins.
    begins: f32,
}

impl Lit {
    /// The distances along the piece from one end of its lit part to the other, `step` apart.
    fn steps(&self, step: f32) -> impl Iterator<Item = f32> + use<> {
        let from = self.from;
        let count = ((self.to - from) / step).ceil() as usize;
        (0..count).map(move |index| from + index as f32 * step)
    }

    fn color_at(&self, band: &Band, distance: f32, opacity: f32) -> ColorU {
        band.color_at(self.begins + distance, opacity)
    }
}

/// The outline of a rounded box, starting where its top edge does.
struct Outline {
    pieces: [Piece; 8],
}

impl Outline {
    fn new(rect: RectF, radius: f32) -> Self {
        let radius = radius
            .min(rect.width() / 2.)
            .min(rect.height() / 2.)
            .max(0.1);
        let (left, top) = (rect.min_x(), rect.min_y());
        let (right, bottom) = (rect.max_x(), rect.max_y());
        let across = rect.width() - 2. * radius;
        let down = rect.height() - 2. * radius;
        let straight = |from, direction, length| Piece::Straight {
            from,
            direction,
            length,
        };
        let arc = |center, start_angle| Piece::Arc {
            center,
            radius,
            start_angle,
        };
        Self {
            pieces: [
                straight(vec2f(left + radius, top), vec2f(1., 0.), across),
                arc(vec2f(right - radius, top + radius), -FRAC_PI_2),
                straight(vec2f(right, top + radius), vec2f(0., 1.), down),
                arc(vec2f(right - radius, bottom - radius), 0.),
                straight(vec2f(right - radius, bottom), vec2f(-1., 0.), across),
                arc(vec2f(left + radius, bottom - radius), FRAC_PI_2),
                straight(vec2f(left, bottom - radius), vec2f(0., -1.), down),
                arc(vec2f(left + radius, top + radius), PI),
            ],
        }
    }

    fn length(&self) -> f32 {
        self.pieces.iter().map(Piece::length).sum()
    }

    fn band_at(&self, elapsed: f64) -> Band {
        let around = self.length();
        let lap = (f64::from(around) / AROUND_SPEED).max(MIN_LAP_SECONDS);
        let head = (elapsed / lap).fract() as f32 * around;
        let length = (around * 0.32).min(700.);
        Band {
            start: head - length,
            length,
        }
    }

    fn lit_by(&self, band: &Band) -> Vec<Lit> {
        let around = self.length();
        let mut lit = Vec::new();
        let mut begins = 0.;
        for piece in self.pieces {
            // A band that has just passed the start of the outline still trails over its end.
            for begins in [begins, begins - around] {
                let from = (band.start - begins).max(0.);
                let to = (band.end() - begins).min(piece.length());
                if from < to {
                    lit.push(Lit {
                        piece,
                        from,
                        to,
                        begins,
                    });
                }
            }
            begins += piece.length();
        }
        lit
    }

    fn paint_band(&self, band: &Band, ctx: &mut PaintContext) {
        let lit = self.lit_by(band);
        for part in &lit {
            for distance in part.steps(HALO_STEP) {
                let color = part.color_at(band, distance, 0.9);
                paint_halo(part.piece.point_at(distance), color, ctx);
            }
        }
        for part in &lit {
            match part.piece {
                Piece::Straight { direction, .. } => {
                    for start in part.steps(STRAIGHT_STEP) {
                        let end = (start + STRAIGHT_STEP).min(part.to);
                        paint_line(
                            (part.piece.point_at(start), part.color_at(band, start, 1.)),
                            (part.piece.point_at(end), part.color_at(band, end, 1.)),
                            direction,
                            ctx,
                        );
                    }
                }
                Piece::Arc { .. } => {
                    for distance in part.steps(ARC_STEP) {
                        let color = part.color_at(band, distance, 1.);
                        paint_dot(part.piece.point_at(distance), color, ctx);
                    }
                }
            }
        }
    }
}

/// One soft patch of light.
fn paint_halo(center: Vector2F, color: ColorU, ctx: &mut PaintContext) {
    let half = HALO_STEP / 2.;
    ctx.scene
        .draw_rect_without_hit_recording(RectF::new(
            center - vec2f(half, half),
            vec2f(HALO_STEP, HALO_STEP),
        ))
        .with_drop_shadow(DropShadow {
            color,
            offset: vec2f(0., 0.),
            blur_radius: HALO_BLUR,
            spread_radius: HALO_BLUR * 3.,
        });
}

/// A stretch of the line between two points on an edge that runs in `direction`.
fn paint_line(
    (start, start_color): (Vector2F, ColorU),
    (end, end_color): (Vector2F, ColorU),
    direction: Vector2F,
    ctx: &mut PaintContext,
) {
    // Widened only across the direction it runs in, so that stretches meet without overlapping.
    let across = vec2f(direction.y().abs(), direction.x().abs()) * (LINE_WIDTH / 2.);
    // Gradients are given from the top left of what they fill, wherever the line comes from.
    let runs_back = direction.x() + direction.y() < 0.;
    let (first, last) = if runs_back {
        (end_color, start_color)
    } else {
        (start_color, end_color)
    };
    ctx.scene
        .draw_rect_without_hit_recording(RectF::from_points(
            start.min(end) - across,
            start.max(end) + across,
        ))
        .with_background(Fill::Gradient {
            start: vec2f(0., 0.),
            end: vec2f(direction.x().abs(), direction.y().abs()),
            start_color: first,
            end_color: last,
        });
}

fn paint_dot(center: Vector2F, color: ColorU, ctx: &mut PaintContext) {
    // Neighboring dots overlap; each is fainter by as much as the others add.
    let overlapping = LINE_WIDTH / ARC_STEP;
    let alpha = 1. - (1. - f32::from(color.a) / 255.).powf(1. / overlapping);
    let half = LINE_WIDTH / 2.;
    ctx.scene
        .draw_rect_without_hit_recording(RectF::new(
            center - vec2f(half, half),
            vec2f(LINE_WIDTH, LINE_WIDTH),
        ))
        .with_background(ColorU::new(
            color.r,
            color.g,
            color.b,
            (alpha * 255.).round() as u8,
        ))
        .with_corner_radius(CornerRadius::with_all(Radius::Percentage(50.)));
}

/// How long the band takes to cross a bottom edge, in seconds.
const BOTTOM_EDGE_PERIOD: f64 = 2.8;
const BOTTOM_EDGE_COLUMNS: usize = 40;
const HALO_ROW_HEIGHT: f32 = 2.;
const HALO_ROWS: usize = 9;
const HALO_OPACITY: f32 = 0.34;
/// How far from the ends of an edge the light begins to fade.
const EDGE_FADE: f32 = 44.;

/// How much of the light is left `x` along an edge: none at its ends, so that a band leaving it is
/// not cut off where the edge stops and the corner begins.
fn fade_at(x: f32, edge_width: f32) -> f32 {
    let fade = EDGE_FADE.min(edge_width / 3.);
    let nearness = (x.min(edge_width - x) / fade).clamp(0., 1.);
    nearness * nearness * (3. - 2. * nearness)
}

/// The stretches of an edge to fill, each with a gradient of its own. They meet on whole pixels:
/// edges between pixels are blended, which would show as seams.
fn columns(band: &Band, edge_width: f32) -> Vec<(f32, f32)> {
    let step = band.length / BOTTOM_EDGE_COLUMNS as f32;
    let boundary = |column: usize| {
        (band.start + column as f32 * step)
            .clamp(0., edge_width)
            .round()
    };
    (0..BOTTOM_EDGE_COLUMNS)
        .map(|column| (boundary(column), boundary(column + 1)))
        .filter(|(from, to)| to > from)
        .collect()
}

/// A line over the border below, and a halo above it that stays inside the box.
fn paint_bottom_edge(origin: Vector2F, size: Vector2F, band: &Band, ctx: &mut PaintContext) {
    let bottom = origin.y() + size.y();
    let rows = HALO_ROWS.min((size.y() / HALO_ROW_HEIGHT) as usize);
    let halo = (0..rows).map(|row| {
        let nearness = 1. - row as f32 / rows as f32;
        (
            bottom - (row + 1) as f32 * HALO_ROW_HEIGHT,
            HALO_ROW_HEIGHT,
            HALO_OPACITY * nearness * nearness,
        )
    });
    let line = (bottom + BORDER_WIDTH - LINE_WIDTH, LINE_WIDTH, 1.);
    let strips: Vec<_> = halo.chain([line]).collect();
    for (from, to) in columns(band, size.x()) {
        let (fade_from, fade_to) = (fade_at(from, size.x()), fade_at(to, size.x()));
        for (top, height, opacity) in &strips {
            ctx.scene
                .draw_rect_without_hit_recording(RectF::new(
                    vec2f(origin.x() + from, *top),
                    vec2f(to - from, *height),
                ))
                .with_background(Fill::Gradient {
                    start: vec2f(0., 0.),
                    end: vec2f(1., 0.),
                    start_color: band.color_at(from, opacity * fade_from),
                    end_color: band.color_at(to, opacity * fade_to),
                });
        }
    }
}

impl Element for RunningGlow {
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
        if let Some(size) = self.size {
            self.paint_glow(origin, size, ctx);
        }
        self.child.paint(origin, ctx, app);
        ctx.repaint_after(FRAME_INTERVAL);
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
#[path = "running_glow_tests.rs"]
mod tests;
