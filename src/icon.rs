/// Генерирует 32x32 RGBA иконку (фиолетовый скруглённый квадрат Discord + белая музыкальная нота).
pub fn generate_app_icon_rgba() -> (Vec<u8>, u32, u32) {
    let size = 32u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];

    for y in 0..size {
        for x in 0..size {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;

            // Скруглённый квадрат (радиус 7px)
            let dx = (fx - 16.0).abs() - 9.0;
            let dy = (fy - 16.0).abs() - 9.0;
            let dist = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - 7.0;

            let idx = ((y * size + x) * 4) as usize;
            if dist <= 0.6 {
                let alpha = ((-dist + 0.6).clamp(0.0, 1.0) * 255.0) as u8;
                // Цвет ноты (белый) или фон (#5865F2)
                if is_note_pixel(fx, fy) {
                    rgba[idx] = 255;
                    rgba[idx + 1] = 255;
                    rgba[idx + 2] = 255;
                    rgba[idx + 3] = alpha;
                } else {
                    // Лёгкий градиент от #5865F2 к #4752C4
                    let t = (fy / 32.0).clamp(0.0, 1.0);
                    rgba[idx] = (88.0 - 17.0 * t) as u8;
                    rgba[idx + 1] = (101.0 - 19.0 * t) as u8;
                    rgba[idx + 2] = (242.0 - 46.0 * t) as u8;
                    rgba[idx + 3] = alpha;
                }
            }
        }
    }

    (rgba, size, size)
}

fn is_note_pixel(x: f32, y: f32) -> bool {
    // Два кружка нот внизу
    let left_head = (x - 11.5).hypot(y - 21.5) <= 3.1;
    let right_head = (x - 20.5).hypot(y - 19.5) <= 3.1;
    // Две вертикальные ножки
    let left_stem = (12.6..=15.0).contains(&x) && (9.5..=21.5).contains(&y);
    let right_stem = (21.6..=24.0).contains(&x) && (7.5..=19.5).contains(&y);
    // Верхняя наклонная перекладина
    let in_beam_x = (12.6..=24.0).contains(&x);
    let beam_y = 10.5 - (x - 12.6) * (2.0 / 11.4);
    let beam = in_beam_x && (y - beam_y).abs() <= 1.8;

    left_head || right_head || left_stem || right_stem || beam
}
