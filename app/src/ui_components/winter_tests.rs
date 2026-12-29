use super::*;

const WIDTH: f32 = 600.;

#[test]
fn it_is_winter_from_december_through_february() {
    let on = |month, day| is_season(NaiveDate::from_ymd_opt(2026, month, day).expect("a date"));

    assert!(on(12, 1) && on(1, 15) && on(2, 28));
    assert!(!on(11, 30) && !on(3, 1) && !on(7, 1));
}

#[test]
fn snow_lies_along_the_whole_edge_and_runs_out_at_its_ends() {
    assert_eq!(snow_depth(0., WIDTH), 0.);
    assert_eq!(snow_depth(WIDTH, WIDTH), 0.);
    for x in 30..570 {
        let depth = snow_depth(x as f32, WIDTH);
        assert!((0.5..6.).contains(&depth), "{depth} deep at {x}");
    }
}

#[test]
fn snow_follows_the_rounded_corners() {
    let radius = 17.;

    assert_eq!(corner_drop(0., WIDTH, radius), radius);
    assert_eq!(corner_drop(radius, WIDTH, radius), 0.);
    assert_eq!(corner_drop(WIDTH / 2., WIDTH, radius), 0.);
    assert_eq!(corner_drop(WIDTH, WIDTH, radius), radius);
}

#[test]
fn flakes_stay_in_the_sky() {
    for index in 0..MAX_FLAKES {
        let flake = Flake::nth(index);
        for elapsed in [0., 1.7, 60., 86_400.] {
            let position = flake.position(elapsed, WIDTH);

            assert!((0. ..=WIDTH).contains(&position.x()));
            assert!((0. ..=SKY_HEIGHT).contains(&position.y()));
        }
    }
}
