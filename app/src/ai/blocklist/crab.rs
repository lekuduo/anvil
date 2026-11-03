//! Pixel crabs for the subagents panel, one costume each.
//!
//! The crab and its costumes are ported from savvy-progress
//! (<https://github.com/JohnnyVizz/claude-kit/tree/main/plugins/savvy-progress>, MIT), which
//! takes the crab from DockCrab (Clawdy). Each is drawn on a 30×28 grid of square units; a
//! working crab walks, its legs stepping in turn while its body bobs.
use pathfinder_color::ColorU;
use warpui::elements::{ConstrainedBox, Container, Empty, Flex, ParentElement};
use warpui::Element;

const GRID_WIDTH: usize = 30;
const GRID_HEIGHT: usize = 28;

const CLAY: ColorU = rgb(0xD9, 0x77, 0x57);
const INK: ColorU = rgb(0x1F, 0x1E, 0x1D);
const WHITE: ColorU = rgb(0xFF, 0xFF, 0xFF);

/// What a crab wears, which also gives it its colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Costume {
    /// An astronaut in a glass dome.
    Astronaut,
    /// A detective in a deerstalker, with a magnifier.
    Detective,
    /// An engineer in a hard hat, with a wrench.
    Engineer,
    /// A chef in a toque, with a pan and an omelette.
    Chef,
    /// A racer in a helmet, with a checkered flag.
    Racer,
    /// A pirate with a cutlass.
    Pirate,
}

/// Costumes in the order they are handed out, so subagents started together look different.
const ROTATION: [Costume; 6] = [
    Costume::Racer,
    Costume::Chef,
    Costume::Engineer,
    Costume::Detective,
    Costume::Astronaut,
    Costume::Pirate,
];

impl Costume {
    /// The costume for the subagent at `index` among those started together.
    pub(crate) fn for_index(index: usize) -> Self {
        ROTATION[index % ROTATION.len()]
    }

    /// The costume's accent, used for everything else about its subagent too.
    pub(crate) fn color(self) -> ColorU {
        match self {
            Self::Astronaut => rgb(0x7F, 0x77, 0xDD),
            Self::Detective => rgb(0xD8, 0x5A, 0x30),
            Self::Engineer => rgb(0xBA, 0x75, 0x17),
            Self::Chef => rgb(0x37, 0x8A, 0xDD),
            Self::Racer => rgb(0x1D, 0x9E, 0x75),
            Self::Pirate => rgb(0x2B, 0xA3, 0xA8),
        }
    }
}

/// Which way a pixel moves while the crab walks.
#[derive(Clone, Copy)]
enum Part {
    /// The body and everything it carries, which bob together.
    Body,
    FrontLegs,
    BackLegs,
}

struct Canvas {
    cells: [[Option<ColorU>; GRID_WIDTH]; GRID_HEIGHT],
    /// Which of the animation's four frames to draw, or none for a crab standing still.
    frame: Option<u8>,
    /// Whether the crab floats rather than walks.
    floats: bool,
}

impl Canvas {
    fn fill(&mut self, x: i32, y: i32, width: i32, height: i32, color: ColorU, part: Part) {
        self.fill_moved(x, y, width, height, color, part, (0, 0));
    }

    /// Fills a rectangle displaced by `offset`, on top of how its part moves.
    #[allow(clippy::too_many_arguments)]
    fn fill_moved(
        &mut self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        color: ColorU,
        part: Part,
        offset: (i32, i32),
    ) {
        let dy = match (self.frame, self.floats, part) {
            (Some(frame), true, _) => -i32::from(matches!(frame, 1 | 2)),
            (Some(frame), false, Part::FrontLegs) if frame % 2 == 0 => -1,
            (Some(frame), false, Part::BackLegs) if frame % 2 == 1 => -1,
            (Some(frame), false, Part::Body) if frame % 2 == 1 => 1,
            _ => 0,
        };
        let (x, y) = (x + offset.0, y + offset.1 + dy);
        for row in y..y + height {
            for column in x..x + width {
                let (Ok(row), Ok(column)) = (usize::try_from(row), usize::try_from(column)) else {
                    continue;
                };
                if let Some(cell) = self.cells.get_mut(row).and_then(|r| r.get_mut(column)) {
                    *cell = Some(match *cell {
                        Some(below) if color.a < 255 => blend(below, color),
                        _ => color,
                    });
                }
            }
        }
    }

    fn body(&mut self, x: i32, y: i32, width: i32, height: i32, color: ColorU) {
        self.fill(x, y, width, height, color, Part::Body);
    }

    /// A prop: part of the body, displaced by its own motion.
    fn prop(&mut self, x: i32, y: i32, width: i32, height: i32, color: ColorU, offset: (i32, i32)) {
        self.fill_moved(x, y, width, height, color, Part::Body, offset);
    }

    /// Draws `rows` at (x, y), each character a pixel in the colour `palette` gives it.
    fn stamp(&mut self, x: i32, y: i32, rows: &[&str], palette: &[(char, ColorU)]) {
        self.stamp_moved(x, y, rows, palette, (0, 0));
    }

    fn stamp_moved(
        &mut self,
        x: i32,
        y: i32,
        rows: &[&str],
        palette: &[(char, ColorU)],
        offset: (i32, i32),
    ) {
        for (dy, row) in rows.iter().enumerate() {
            for (dx, pixel) in row.chars().enumerate() {
                if let Some((_, color)) = palette.iter().find(|(key, _)| *key == pixel) {
                    self.prop(x + dx as i32, y + dy as i32, 1, 1, *color, offset);
                }
            }
        }
    }

    /// The frame being drawn, counting a still crab as on its first.
    fn tick(&self) -> u8 {
        self.frame.unwrap_or(0)
    }

    /// The crab itself: `arm_raise` lifts the front claw for a costume that holds something,
    /// and `arm_offset` moves it with what it holds.
    fn crab(&mut self, arm_raise: i32, arm_offset: (i32, i32)) {
        self.body(7, 10, 16, 12, CLAY);
        self.body(3, 14, 4, 4, CLAY);
        self.prop(23, 14 - arm_raise, 4, 4, CLAY, arm_offset);
        self.body(9, 12, 2, 2, INK);
        self.body(19, 12, 2, 2, INK);
        for x in [7, 17] {
            self.fill(x, 22, 2, 4, CLAY, Part::FrontLegs);
        }
        for x in [11, 21] {
            self.fill(x, 22, 2, 4, CLAY, Part::BackLegs);
        }
    }

    /// Dresses the crab and moves its props for the current frame, after the original's
    /// CSS animations reduced to four steps.
    fn dress(&mut self, costume: Costume) {
        let accent = costume.color();
        let frame = self.tick();
        let is_moving = self.frame.is_some();
        match costume {
            // Floats instead of walking; the antenna and the star blink.
            Costume::Astronaut => {
                self.crab(0, (0, 0));
                let rim = rgb(0xE6, 0xE8, 0xEE);
                let steel = rgb(0xC9, 0xCC, 0xD2);
                let star = rgb(0xF5, 0xC5, 0x42);
                self.body(6, 7, 18, 1, rim);
                self.body(5, 8, 1, 14, rim);
                self.body(24, 8, 1, 14, rim);
                self.body(6, 22, 18, 1, steel);
                self.body(6, 8, 18, 14, rgba(169, 214, 245, 82));
                self.body(8, 9, 2, 1, WHITE);
                self.body(8, 10, 1, 2, WHITE);
                self.body(14, 4, 2, 3, steel);
                if !(is_moving && frame >= 2) {
                    self.body(14, 2, 2, 2, accent);
                }
                self.body(13, 18, 4, 2, accent);
                if !(is_moving && frame % 2 == 1) {
                    self.body(27, 3, 1, 3, star);
                    self.body(26, 4, 3, 1, star);
                }
            }
            // The magnifier sweeps down and back, and its glint blinks.
            Costume::Detective => {
                let sweep = if is_moving {
                    [(0, 0), (-1, 1), (-2, 2), (-1, 1)][usize::from(frame)]
                } else {
                    (0, 0)
                };
                self.crab(4, sweep);
                let brown = rgb(0x7A, 0x4A, 0x26);
                self.stamp(
                    6,
                    3,
                    &[
                        "......bbbbbb......",
                        "....bbcbbcbbbb....",
                        "...bbbbbbbbbbbb...",
                        "..bcbbcbbcbbcbbb..",
                        ".bbbbbbbbbbbbbbbb.",
                        "dddddddddddddddddd",
                    ],
                    &[
                        ('b', brown),
                        ('c', rgb(0xA0, 0x70, 0x3F)),
                        ('d', rgb(0x5A, 0x35, 0x19)),
                    ],
                );
                self.body(6, 9, 18, 1, accent);
                self.stamp_moved(
                    23,
                    1,
                    &[".kkk.", "k...k", "k...k", "k...k", ".kkk."],
                    &[('k', rgb(0x3A, 0x3A, 0x3C))],
                    sweep,
                );
                self.prop(24, 2, 3, 3, rgba(169, 214, 245, 179), sweep);
                self.prop(25, 6, 1, 4, brown, sweep);
                if !(is_moving && frame < 2) {
                    self.prop(24, 2, 1, 1, WHITE, sweep);
                }
            }
            // The wrench turns the bolt back and forth.
            Costume::Engineer => {
                self.crab(0, (0, 0));
                self.stamp(
                    6,
                    4,
                    &[
                        ".....yyyyyyyy.....",
                        "...yyyyyhhyyyyy...",
                        "..yyyyyyhhyyyyyy..",
                        "..yyyyyyhhyyyyyy..",
                        ".yyyyyyyhhyyyyyyy.",
                        "dddddddddddddddddd",
                    ],
                    &[
                        ('y', rgb(0xF5, 0xC5, 0x42)),
                        ('h', rgb(0xFB, 0xE0, 0x8A)),
                        ('d', rgb(0xC9, 0x9A, 0x1E)),
                    ],
                );
                self.body(13, 5, 4, 2, accent);
                let wrench: &[&str] = if is_moving && frame % 2 == 1 {
                    &["s.s.", ".ss.", "..s.", "...s"]
                } else {
                    &[".s.s", "sss.", ".s..", ".s.."]
                };
                self.stamp(0, 10, wrench, &[('s', rgb(0x8E, 0x92, 0x9A))]);
            }
            // The pan tilts and the omelette flips up out of it.
            Costume::Chef => {
                let tilt = if is_moving && frame == 1 { (0, 1) } else { (0, 0) };
                self.crab(4, tilt);
                let pan = rgb(0x4A, 0x4A, 0x48);
                self.stamp(
                    6,
                    0,
                    &[
                        "........lll.......",
                        ".......lllll......",
                        ".wwwwgwwwwwwgwwwww",
                        "wwwwwwwwwwwwwwwwww",
                        "wwwwwwwwwwwwwwwwww",
                        "wwwwwgwwwwwggwwwww",
                        ".wwwwgwwwwwggwwwww",
                        ".dddbbbbbbbbbbbbb.",
                        ".dddbbbbbbbbbbbbb.",
                        ".dddbbbbbbbbbbbbb.",
                    ],
                    &[
                        ('w', rgb(0xF4, 0xF3, 0xEE)),
                        ('l', rgb(0xF7, 0xF6, 0xF2)),
                        ('g', rgb(0xD2, 0xD1, 0xC8)),
                        ('b', accent),
                        ('d', rgb(0xB4, 0x5F, 0x43)),
                    ],
                );
                self.prop(22, 8, 7, 2, pan, tilt);
                self.prop(26, 10, 1, 1, pan, tilt);
                let toss = if is_moving {
                    [0, -5, -3, 0][usize::from(frame)]
                } else {
                    0
                };
                self.prop(24, 7, 3, 1, rgb(0xF5, 0xB7, 0x31), (0, toss));
            }
            // The checkered flag flutters.
            Costume::Racer => {
                self.crab(4, (0, 0));
                let white = rgb(0xF8, 0xF6, 0xF1);
                self.stamp(
                    6,
                    5,
                    &[
                        "....rrrrrrrrrr....",
                        "..rrrrrrwwrrrrrr..",
                        ".rrrrrrrwwrrrrrrr.",
                        ".rrrrrrrwwrrrrrrr.",
                        ".rrrrrrrwwrrrrrrr.",
                        ".kkkkkkkkkkkkkkkkr",
                    ],
                    &[('r', accent), ('w', white), ('k', INK)],
                );
                self.body(25, 1, 1, 9, rgb(0x8E, 0x92, 0x9A));
                let flag: &[&str] = if is_moving && frame % 2 == 1 {
                    &["kwkw", "wkwk", ".wkw"]
                } else {
                    &["wkwk", "kwkw", "wkwk"]
                };
                self.stamp(26, 1, flag, &[('w', white), ('k', INK)]);
            }
            // The cutlass fences, swinging out and back.
            Costume::Pirate => {
                self.crab(0, (0, 0));
                self.stamp(
                    5,
                    3,
                    &[
                        ".kk..............kk.",
                        ".kkk....kkkk....kkk.",
                        "..kkkkkkkwwkkkkkkk..",
                        "..kkkkkkkkkkkkkkkk..",
                        ".gggggggggggggggggg.",
                    ],
                    &[
                        ('k', rgb(0x55, 0x51, 0x4C)),
                        ('w', rgb(0xF8, 0xF6, 0xF1)),
                        ('g', accent),
                    ],
                );
                self.body(7, 11, 11, 1, INK);
                self.body(18, 11, 4, 3, INK);
                let blade = rgb(0xC9, 0xCC, 0xD2);
                if is_moving && frame % 2 == 1 {
                    for step in 0..9 {
                        self.body(29 - step / 3, 6 + step, 1, 1, blade);
                    }
                } else {
                    self.body(27, 6, 1, 9, blade);
                }
                self.body(26, 15, 3, 1, rgb(0x7A, 0x4A, 0x26));
            }
        }
    }
}

/// Draws a crab in `costume`, each grid unit `unit` points square. `frame` is which of
/// the four animation frames a working crab is on, or none for one standing still; `dim`
/// fades it.
pub(crate) fn render_crab(
    costume: Costume,
    unit: f32,
    frame: Option<u8>,
    dim: bool,
) -> Box<dyn Element> {
    let mut canvas = Canvas {
        cells: [[None; GRID_WIDTH]; GRID_HEIGHT],
        frame: frame.map(|frame| frame % 4),
        floats: costume == Costume::Astronaut,
    };
    canvas.dress(costume);

    // Runs of one colour are drawn as one box, so a crab is tens of boxes, not hundreds.
    let mut rows = Flex::column();
    for row in &canvas.cells {
        let mut line = Flex::row();
        let mut start = 0;
        while start < GRID_WIDTH {
            let color = row[start];
            let mut end = start + 1;
            while end < GRID_WIDTH && row[end] == color {
                end += 1;
            }
            let run = ConstrainedBox::new(Empty::new().finish())
                .with_width(unit * (end - start) as f32)
                .with_height(unit)
                .finish();
            line.add_child(match color {
                Some(color) => {
                    let color = if dim { faded(color) } else { color };
                    Container::new(run).with_background_color(color).finish()
                }
                None => run,
            });
            start = end;
        }
        rows.add_child(line.finish());
    }
    rows.finish()
}

/// The width of a crab drawn with `unit`.
pub(crate) fn crab_width(unit: f32) -> f32 {
    unit * GRID_WIDTH as f32
}

const fn rgb(r: u8, g: u8, b: u8) -> ColorU {
    ColorU { r, g, b, a: 255 }
}

const fn rgba(r: u8, g: u8, b: u8, a: u8) -> ColorU {
    ColorU { r, g, b, a }
}

/// `over` painted onto `below`.
fn blend(below: ColorU, over: ColorU) -> ColorU {
    let alpha = over.a as f32 / 255.;
    let mix = |b: u8, o: u8| (b as f32 * (1. - alpha) + o as f32 * alpha).round() as u8;
    ColorU {
        r: mix(below.r, over.r),
        g: mix(below.g, over.g),
        b: mix(below.b, over.b),
        a: below.a.max(over.a),
    }
}

fn faded(color: ColorU) -> ColorU {
    ColorU {
        a: (color.a as f32 * 0.45) as u8,
        ..color
    }
}

#[cfg(test)]
#[path = "crab_tests.rs"]
mod tests;
