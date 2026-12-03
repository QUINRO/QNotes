use super::*;

#[test]
fn marker_crossing_has_full_uniform_coverage_without_internal_gaps() {
    let path = [
        [15., 15., 0.5],
        [75., 75., 0.5],
        [15., 75., 0.5],
        [75., 15., 0.5],
    ];
    let mask = raster(&path, Nib::Marker, Pos2::ZERO, 1., 12., 96, 96).expect("rendered mask");
    for (x, y) in [(24, 24), (45, 45), (44, 45), (45, 44), (45, 75), (71, 72)] {
        assert_eq!(
            mask.pixel(x, y).expect("sample").alpha(),
            255,
            "gap at {x},{y}"
        );
    }
    assert_eq!(mask.pixel(45, 10).expect("outside sample").alpha(), 0);
}

#[test]
fn pencil_applies_deterministic_grain_and_brush_tapers() {
    let path = [[15., 40., 0.75], [45., 40., 0.75], [75., 40., 0.75]];
    let pencil = raster(&path, Nib::Pencil, Pos2::ZERO, 2., 8., 180, 160).expect("pencil");
    let values = (45..130)
        .filter_map(|x| pencil.pixel(x, 80).map(|p| p.alpha()))
        .collect::<HashSet<_>>();
    assert!(values.len() > 4);
    assert!(values.iter().all(|&v| v > 0 && v < 255));
    assert!(Nib::Brush.width(0.75, Vec2::X, 0., 60.) < Nib::Brush.width(0.75, Vec2::X, 0.5, 60.));
}

#[test]
fn smoothing_preserves_endpoints_and_softens_pressure_spike() {
    let mut path = [[0., 0., 0.3], [2., 0.4, 0.9], [4., 0., 0.3]];
    smooth(&mut path, Nib::Ball);
    assert_eq!(path[0], [0., 0., 0.3]);
    assert_eq!(path[2], [4., 0., 0.3]);
    assert!(path[1][1] < 0.4);
    assert!(path[1][2] < 0.65);
}
