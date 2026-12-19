use glam::{Mat4, Vec3};
use rera21_client::camera::picking::Ray;

fn cols(matrix: Mat4) -> [[f32; 4]; 4] {
    matrix.to_cols_array_2d()
}

fn unit(v: [f32; 3]) -> f32 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn nearly_same(a: [f32; 3], b: [f32; 3]) -> bool {
    a.iter().zip(b.iter()).all(|(l, r)| (l - r).abs() < 1e-5)
}

#[test]
fn inclusive_ndc_bounds_and_reject_non_finite_matrix() {
    let identity = [
        [1., 0., 0., 0.],
        [0., 1., 0., 0.],
        [0., 0., 1., 0.],
        [0., 0., 0., 1.],
    ];
    assert_eq!(
        Ray::unproject(identity, [1., -1.]),
        Some(Ray {
            origin: [1., -1., 0.],
            direction: [0., 0., 1.],
        })
    );
    assert_eq!(
        Ray::unproject(identity, [-1., 1.]),
        Some(Ray {
            origin: [-1., 1., 0.],
            direction: [0., 0., 1.],
        })
    );
    assert_eq!(Ray::unproject(identity, [-1.01, 0.]), None);
    assert_eq!(Ray::unproject(identity, [0., f32::INFINITY]), None);

    let mut broken = identity;
    broken[2][1] = f32::NAN;
    assert_eq!(Ray::unproject(broken, [0., 0.]), None);
}

#[test]
fn ortho_rays_stay_parallel_while_perspective_diverges() {
    let look = Mat4::look_to_rh(Vec3::ZERO, Vec3::Y, Vec3::Z);
    let ortho = cols(Mat4::orthographic_rh(-8., 8., -8., 8., -64., 64.) * look);
    let left = Ray::unproject(ortho, [-0.5, 0.]).expect("ortho left");
    let right = Ray::unproject(ortho, [0.5, 0.]).expect("ortho right");
    assert!((unit(left.direction) - 1.).abs() < 1e-5);
    assert!((unit(right.direction) - 1.).abs() < 1e-5);
    assert!(nearly_same(left.direction, right.direction));
    assert!(!nearly_same(left.origin, right.origin));

    let perspective = cols(
        Mat4::perspective_rh(65_f32.to_radians(), 1., 0.05, 4096.)
            * Mat4::look_to_rh(Vec3::new(0., 0., 1.5), Vec3::Y, Vec3::Z),
    );
    let near_left = Ray::unproject(perspective, [-0.5, 0.]).expect("persp left");
    let near_right = Ray::unproject(perspective, [0.5, 0.]).expect("persp right");
    assert!((unit(near_left.direction) - 1.).abs() < 1e-5);
    assert!((unit(near_right.direction) - 1.).abs() < 1e-5);
    assert!(!nearly_same(near_left.direction, near_right.direction));
}

#[test]
fn zero_homogeneous_weight_is_rejected() {
    // Invertible VP whose inverse maps the near clip point to w = 0.
    let inverse = Mat4::from_cols_array_2d(&[
        [1., 0., 0., 0.],
        [0., 1., 0., 0.],
        [0., 0., 0., 1.],
        [0., 0., 1., 0.],
    ]);
    assert_eq!(Ray::unproject(cols(inverse.inverse()), [0., 0.]), None);
}
