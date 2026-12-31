// Test-only export of the actual logical-pixel samples from Shape::draw.
// Keep the final tip at (32, 18), including the one physical pearl pixel.
// The player later places the stamp by this point, not the sprite center.
#[cfg(test)]
pub(crate) fn course_pointer(root: &std::path::Path) -> std::io::Result<()> {
    use std::io::{BufWriter, Write};
    let shape = Shape::build(4.);
    let mut out = BufWriter::new(std::fs::File::create(root.join("pen.rgba"))?);
    for i in 0..181 {
        let mut stamp = vec![0_u8; 136 * 148 * 4];
        shape.draw(i as f32 / 30., |[x, y], c| {
            let j = ((y + 18) * 136 + x + 32) as usize * 4;
            for (k, value) in c.into_iter().enumerate() {
                let ink = if k == 3 { 255 } else { u32::from(value) };
                let alpha = u32::from(c[3]);
                let previous = u32::from(stamp[j + k]);
                stamp[j + k] = ((ink * alpha + previous * (255 - alpha) + 127) / 255) as u8;
            }
        });
        let tip = (18 * 136 + 32) * 4;
        assert_eq!(&stamp[tip..tip + 4], &[245, 255, 255, 255]);
        out.write_all(&stamp)?;
    }
    out.flush()
}
