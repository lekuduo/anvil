use super::*;

const COSTUMES: [Costume; 6] = ROTATION;

fn draw(costume: Costume, frame: Option<u8>) -> Canvas {
    let mut canvas = Canvas {
        cells: [[None; GRID_WIDTH]; GRID_HEIGHT],
        frame,
        floats: costume == Costume::Astronaut,
    };
    canvas.dress(costume);
    canvas
}

#[test]
fn every_costume_moves_between_frames() {
    for costume in COSTUMES {
        let frames: Vec<_> = (0..4).map(|frame| draw(costume, Some(frame)).cells).collect();
        assert!(
            frames.windows(2).any(|pair| pair[0] != pair[1]),
            "{costume:?} does not move"
        );
    }
}

#[test]
fn a_still_crab_is_drawn_the_same_every_time() {
    for costume in COSTUMES {
        assert!(draw(costume, None).cells == draw(costume, None).cells);
    }
}

/// Writes every costume's four frames to a PPM sheet for looking at by eye:
/// `cargo test -p warp --lib crab_sheet -- --ignored`, then open the file it prints.
#[test]
#[ignore]
fn crab_sheet() {
    const SCALE: usize = 8;
    let columns = 5;
    let width = GRID_WIDTH * SCALE * columns;
    let height = GRID_HEIGHT * SCALE * COSTUMES.len();
    let mut pixels = vec![[40_u8, 40, 40]; width * height];
    for (row, costume) in COSTUMES.into_iter().enumerate() {
        let frames = [None, Some(0), Some(1), Some(2), Some(3)];
        for (column, frame) in frames.into_iter().enumerate() {
            let canvas = draw(costume, frame);
            for (y, line) in canvas.cells.iter().enumerate() {
                for (x, cell) in line.iter().enumerate() {
                    let Some(color) = cell else { continue };
                    let alpha = color.a as f32 / 255.;
                    let mix = |c: u8| (40. * (1. - alpha) + c as f32 * alpha) as u8;
                    for dy in 0..SCALE {
                        for dx in 0..SCALE {
                            let px = (column * GRID_WIDTH + x) * SCALE + dx;
                            let py = (row * GRID_HEIGHT + y) * SCALE + dy;
                            pixels[py * width + px] = [mix(color.r), mix(color.g), mix(color.b)];
                        }
                    }
                }
            }
        }
    }
    let path = std::env::temp_dir().join("crab_sheet.ppm");
    let mut data = format!("P6 {width} {height} 255\n").into_bytes();
    data.extend(pixels.into_iter().flatten());
    std::fs::write(&path, data).unwrap();
    println!("{}", path.display());
}
