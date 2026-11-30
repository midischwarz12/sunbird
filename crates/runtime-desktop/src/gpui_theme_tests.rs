use super::{
   GeometryGuard,
   QUAD,
   read4,
   scale_list,
   write4,
};

#[repr(align(4))]
#[derive(Clone, Debug, PartialEq)]
struct Quad([u8; 160]);

const BOUNDS: [f32; 4] = [906.0, 244.0, 137.0, 32.0];
const CLIP: [f32; 4] = [906.0, 244.0, 64.0, 32.0];

// GPUI's fill masks for the General & Updates tab at its native 8px radius.
const FILL: [([f32; 4], f32); 5] = [
   ([913.180_36, 245.209_69, 122.639_22, 29.580_627], 0.0),
   ([906.0, 244.0, 137.0, 1.209_686_3], 8.0),
   ([906.0, 274.790_3, 137.0, 1.209_686_3], 8.0),
   ([906.0, 245.209_69, 7.180_359, 29.580_627], 8.0),
   ([1_035.819_6, 245.209_69, 7.180_42, 29.580_627], 8.0),
];

fn clipped_fill() -> [Quad; 4] {
   let [center, top, bottom, left, _] = FILL;
   [center, top, bottom, left].map(|([x, y, width, height], radius)| {
      let width = width.min(CLIP[0] + CLIP[2] - x);
      let mut quad = piece([x, y, width, height], radius);
      quad.0[40..44].copy_from_slice(&1_u32.to_le_bytes());
      write4(&mut quad.0, 68, [0.1, 0.7, 0.4, 0.25]);
      write4(&mut quad.0, 88, [0.9, 0.2, 0.6, 0.75]);
      quad
   })
}

fn clipped_outline() -> [Quad; 3] {
   [
      [906.0, 244.0, 64.0, 2.183_471_7],
      [906.0, 273.816_53, 64.0, 2.183_471_7],
      [906.0, 246.183_47, 7.407_837, 27.633_057],
   ]
   .map(|mask| {
      let mut quad = piece(mask, 8.0);
      write4(&mut quad.0, 112, [0.0, 0.0, 1.0, 0.08]);
      write4(&mut quad.0, 144, [1.0; 4]);
      quad
   })
}

fn piece(mask: [f32; 4], radius: f32) -> Quad {
   let mut quad = Quad([0; 160]);
   quad.0[..4].copy_from_slice(&6_u32.to_le_bytes());
   write4(&mut quad.0, 8, BOUNDS);
   write4(&mut quad.0, 24, mask);
   write4(&mut quad.0, 128, [radius; 4]);
   quad
}

fn draw(quads: &mut [Quad], scale: f32, inspect: impl FnOnce(&[Quad])) {
   let original = quads.to_vec();
   let header = [quads.len(), quads.as_mut_ptr() as usize, quads.len()];
   let mut guard = GeometryGuard { saved: Vec::new() };
   // SAFETY: the header describes aligned 160-byte quads that stay live through
   // guard drop.
   unsafe { scale_list(header.as_ptr() as usize, 0, &QUAD, scale, &mut guard.saved) }.unwrap();
   for (quad, before) in quads.iter().zip(&original) {
      assert_eq!(quad.0[..24], before.0[..24]);
      assert_eq!(quad.0[40..128], before.0[40..128]);
      assert_eq!(quad.0[144..], before.0[144..]);
   }
   inspect(quads);
   drop(guard);
   assert_eq!(quads, original);
}

#[test]
fn doubled_tab_radius_cuts_the_corner_out_of_the_fill() {
   let mut quads = FILL.map(|(mask, radius)| {
      let mut quad = piece(mask, radius);
      write4(&mut quad.0, 48, [0.0, 0.0, 1.0, 1.0]);
      quad
   });
   draw(&mut quads, 2.0, |quads| {
      let fills_pixel = |px: f32, py: f32| {
         quads.iter().any(|quad| {
            let [left, top, width, height] = read4(&quad.0, 24);
            let radius = read4(&quad.0, 128)[0];
            (left..left + width).contains(&(px + BOUNDS[0]))
               && (top..top + height).contains(&(py + BOUNDS[1]))
               && (radius - px).max(0.0).hypot((radius - py).max(0.0)) <= radius
         })
      };
      assert!(
         !fills_pixel(7.5, 1.5),
         "square of fill outside the themed corner"
      );
      assert!(
         fills_pixel(12.5, 1.5),
         "missing fill inside the themed corner"
      );
   });
}

#[test]
fn clipped_gradient_and_outline_each_draw_once_within_the_ancestor_clip() {
   let mut quads = clipped_fill().to_vec();
   let outline_at = quads.len();
   quads.extend(clipped_outline());
   draw(&mut quads, 2.0, |quads| {
      let layers: [&[Quad]; 2] = quads.split_at(outline_at).into();
      for layer in layers {
         let mut visible = layer.iter().filter(|q| {
            let [_, _, width, height] = read4(&q.0, 24);
            width > 0.0 && height > 0.0
         });
         let shape = visible.next().unwrap();
         assert_eq!(read4(&shape.0, 24), CLIP);
         assert_eq!(read4(&shape.0, 128), [16.0; 4]);
         assert!(visible.next().is_none());
      }
   });
}

fn assert_masks_preserved(quads: &mut [Quad], scale: f32) {
   let masks: Vec<_> = quads.iter().map(|q| read4(&q.0, 24)).collect();
   draw(quads, scale, |quads| {
      for (quad, mask) in quads.iter().zip(masks) {
         assert_eq!(read4(&quad.0, 24), mask);
      }
   });
}

#[test]
fn disjoint_clips_of_identical_outlines_stay_separate() {
   let [mut top, mut bottom, _] = clipped_outline();
   write4(&mut top.0, 24, [914.0, 244.0, 2.0, 2.183_471_7]);
   write4(&mut bottom.0, 24, [914.0, 273.816_53, 2.0, 2.183_471_7]);
   assert_masks_preserved(&mut [top, bottom], 2.0);
}

#[test]
fn touching_outline_strips_keep_the_cutout_between_their_masks() {
   let [top, _, left] = clipped_outline();
   assert_masks_preserved(&mut [top, left], 2.0);
}

#[test]
fn strips_with_different_paint_or_order_stay_separate() {
   for field in [0, 40, 68] {
      let mut quads = clipped_fill();
      quads[3].0[field] ^= 1;
      assert_masks_preserved(&mut quads, 2.0);
   }
}

#[test]
fn shrinking_or_unchanged_radii_keep_the_host_masks() {
   for scale in [0.5, 1.0] {
      assert_masks_preserved(&mut clipped_fill(), scale);
   }
}
