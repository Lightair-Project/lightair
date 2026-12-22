//! Every face in a picture, by Apple's Vision (macOS): for Face blur, which hides them all
//! (`autoframe`). The picture is the small copy the face filters already make; Vision itself is
//! called by lightair-render's one wrapper (`reframe::vision`, also the Editor's reframing).

use lightair_render::reframe::vision::{Find, find_bgra};

/// The faces in a BGRA picture: (x, y, width, height) each, 0..1 from its top left. Also none
/// when they couldn't be looked for: what hides faces asks [`find`].
pub fn faces(bgra: &mut [u8], width: usize, height: usize, stride: usize) -> Vec<[f32; 4]> {
    find(bgra, width, height, stride).unwrap_or_default()
}

/// [`faces`], or `None` when they couldn't be looked for (none found is an empty list): Face blur
/// hides the whole picture then.
pub fn find(bgra: &mut [u8], width: usize, height: usize, stride: usize) -> Option<Vec<[f32; 4]>> {
    find_bgra(bgra, width, height, stride, Find::Faces)
}
