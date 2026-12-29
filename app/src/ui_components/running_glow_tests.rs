use super::*;

const EDGE_WIDTH: f32 = 400.;

fn outline() -> Outline {
    Outline::new(RectF::new(vec2f(10., 20.), vec2f(700., 90.)), 14.)
}

#[test]
fn a_crossing_band_starts_and_ends_out_of_sight() {
    for phase in [0., 1.] {
        let band = Band::crossing(phase, EDGE_WIDTH);
        assert!(columns(&band, EDGE_WIDTH).is_empty(), "visible at {phase}");
    }
    assert!(!columns(&Band::crossing(0.5, EDGE_WIDTH), EDGE_WIDTH).is_empty());
}

#[test]
fn columns_stay_on_the_edge_and_leave_no_gaps() {
    for step in 0..=20 {
        let columns = columns(&Band::crossing(step as f32 / 20., EDGE_WIDTH), EDGE_WIDTH);

        assert!(
            columns
                .iter()
                .all(|(from, to)| *from >= 0. && *to <= EDGE_WIDTH)
        );
        assert!(columns.windows(2).all(|pair| pair[0].1 == pair[1].0));
    }
}

#[test]
fn a_band_fades_out_at_both_ends_and_runs_from_blue_to_green() {
    let band = Band::crossing(0.5, EDGE_WIDTH);
    let rgb = |distance: f32| {
        let color = band.color_at(distance, 1.);
        (color.r, color.g, color.b)
    };

    assert_eq!(band.color_at(band.start, 1.).a, 0);
    assert_eq!(band.color_at(band.end(), 1.).a, 0);
    assert_eq!(band.color_at(band.start + band.length / 2., 1.).a, 255);
    assert_eq!(rgb(band.start), PALETTE[0]);
    assert_eq!(rgb(band.end()), PALETTE[PALETTE.len() - 1]);
}

#[test]
fn the_pieces_of_an_outline_join_up_all_the_way_around() {
    let pieces = outline().pieces;

    for (index, piece) in pieces.iter().enumerate() {
        let next = &pieces[(index + 1) % pieces.len()];
        let gap = piece.point_at(piece.length()) - next.point_at(0.);
        assert!(gap.length() < 0.01, "gap after piece {index}: {gap:?}");
    }
}

#[test]
fn the_band_is_as_long_wherever_it_is_on_its_way_around() {
    let outline = outline();

    for second in 0..40 {
        let band = outline.band_at(f64::from(second) * 0.37);
        let lit: f32 = outline
            .lit_by(&band)
            .iter()
            .map(|part| part.to - part.from)
            .sum();
        assert!(
            (lit - band.length).abs() < 0.1,
            "{lit} of {} lit at {second}",
            band.length
        );
    }
}

#[test]
fn light_on_an_edge_is_gone_by_its_ends() {
    assert_eq!(fade_at(0., EDGE_WIDTH), 0.);
    assert_eq!(fade_at(EDGE_WIDTH, EDGE_WIDTH), 0.);
    assert_eq!(fade_at(EDGE_WIDTH / 2., EDGE_WIDTH), 1.);
    // Even where the fades from both ends nearly meet.
    assert_eq!(fade_at(15., 30.), 1.);
}
