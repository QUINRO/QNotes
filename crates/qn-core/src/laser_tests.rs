use super::*;

const A: [f32; 3] = [2., 3., 0.5];
const B: [f32; 3] = [4., 5., 0.5];

#[test]
fn separate_strokes_share_the_inactivity_deadline() {
    let mut laser = LaserSession::default();
    laser.begin("p1", Mode::Trail, 0.);
    laser.end(vec![A, B], 0.2);
    assert_eq!(laser.paths(0.69).next().unwrap().1, 1.);
    laser.begin("p1", Mode::Trail, 0.6);
    laser.end(vec![B], 1.5);
    assert_eq!(
        laser.paths(2.).collect::<Vec<_>>(),
        [(&[A, B][..], 1.), (&[B][..], 1.)]
    );
    assert!(laser.paths(2.5).all(|(_, alpha)| alpha == 0.5));
    assert!(laser.paths(3.).all(|(_, alpha)| alpha == 0.));
}

#[test]
fn expiry_page_and_mode_changes_clear_prior_paths() {
    let mut laser = LaserSession::default();
    laser.begin("p1", Mode::Dot, 0.);
    laser.end(vec![A], 0.);
    laser.begin("p1", Mode::Dot, 4.);
    assert_eq!(laser.paths(4.).count(), 0);
    laser.end(vec![A], 4.);
    laser.begin("p2", Mode::Dot, 5.);
    assert_eq!(laser.paths(5.).count(), 0);
    laser.end(vec![B], 5.);
    laser.begin("p2", Mode::Trail, 5.5);
    assert_eq!(laser.paths(5.5).count(), 0);
}

#[test]
fn canceled_contact_releases_existing_paths_and_legacy_line_becomes_dot() {
    let mut laser = LaserSession::default();
    assert_eq!(Mode::from_setting(Some("line")), Mode::Dot);
    laser.begin("p1", Mode::Dot, 0.);
    laser.end(vec![A], 0.);
    laser.begin("p1", Mode::Dot, 0.4);
    laser.end(Vec::new(), 2.);
    assert_eq!(laser.paths(3.).collect::<Vec<_>>(), [(&[A][..], 0.5)]);
}

#[test]
fn a_new_contact_brings_a_fading_path_back_to_full_glow() {
    let mut laser = LaserSession::default();
    laser.begin("p1", Mode::Trail, 0.);
    laser.end(vec![A, B], 0.);
    // Fading starts half a second after release and is half way at 1.0.
    assert_eq!(laser.paths(0.4).next().unwrap().1, 1.);
    assert_eq!(laser.paths(1.).next().unwrap().1, 0.5);
    laser.begin("p1", Mode::Trail, 1.);
    assert_eq!(laser.paths(1.).next().unwrap().1, 1.);
    laser.end(vec![B, A], 1.1);
    assert_eq!(
        laser.paths(1.25).map(|(_, a)| a).collect::<Vec<_>>(),
        [1., 1.]
    );
}
