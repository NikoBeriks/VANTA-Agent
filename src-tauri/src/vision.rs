use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::Cursor;

const PREFIX: &str = "data:image/png;base64,";
const MAX_IMAGES: usize = 2;
const MAX_PNG_BYTES: usize = 2 * 1024 * 1024;
const MAX_EDGE: u32 = 1536;
const INVALID_PNG: &str =
    "Вложение должно быть корректным статическим PNG до 1536 пикселей и 2 МиБ";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageInput {
    pub data_url: String,
    pub monitor: Option<crate::computer::display::Monitor>,
    #[serde(default)]
    pub region: Option<crate::computer::display::CaptureRegion>,
}

#[derive(Clone, Default)]
pub struct Images(Vec<Image>);

#[derive(Clone)]
struct Image {
    data_url: String,
    width: u32,
    height: u32,
    monitor: Option<crate::computer::display::Monitor>,
    region: Option<crate::computer::display::CaptureRegion>,
}

impl Images {
    pub fn prepare(input: Vec<ImageInput>) -> Result<Self, String> {
        if input.len() > MAX_IMAGES {
            return Err("Доступно до двух изображений на задачу".into());
        }
        let images = input
            .into_iter()
            .map(|item| {
                let mut image = clean_png(&item.data_url)?;
                if let Some(monitor) = &item.monitor {
                    monitor.physical_point(0, 0)?;
                }
                if let Some(region) = &item.region {
                    if region.width <= 0 || region.height <= 0 {
                        return Err("Некорректные размеры области снимка".into());
                    }
                }
                image.monitor = item.monitor;
                image.region = item.region;
                Ok(image)
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(Self(images))
    }

    pub fn resolve_snapshot_point(
        &self,
        space: crate::computer::input::CoordSpace,
        x: i32,
        y: i32,
    ) -> Result<(i32, i32), String> {
        use crate::computer::input::CoordSpace;
        if space == CoordSpace::Physical {
            return Ok((x, y));
        }
        let image = self
            .0
            .iter()
            .rev()
            .find(|img| img.region.is_some() || img.monitor.is_some())
            .ok_or("Для координат image/normalized требуется вложенный снимок экрана или окна")?;
        let region = image
            .region
            .clone()
            .or_else(|| {
                image
                    .monitor
                    .as_ref()
                    .map(crate::computer::display::CaptureRegion::from_monitor)
            })
            .ok_or("У снимка отсутствует геометрия области")?;
        match space {
            CoordSpace::Physical => Ok((x, y)),
            CoordSpace::Image => region.image_to_physical(x, y, image.width, image.height),
            CoordSpace::Normalized => region.normalized_to_physical(x, y),
        }
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn estimated_tokens(&self) -> u64 {
        self.0
            .iter()
            .map(|image| {
                let tiles = u64::from(image.width.div_ceil(512) * image.height.div_ceil(512));
                128 + tiles * 256
            })
            .sum()
    }

    pub fn message(&self, task: &str, computer_control: bool) -> Value {
        let mut parts = vec![json!({"type":"text","text":task})];
        for image in &self.0 {
            let area = image.region.as_ref().cloned().or_else(|| {
                image
                    .monitor
                    .as_ref()
                    .map(crate::computer::display::CaptureRegion::from_monitor)
            });
            if let Some(region) = area.as_ref().filter(|_| computer_control) {
                let context = format!(
                    "Следующее изображение — сохранённый снимок экрана/окна. Его размер {}×{} пикселей. Начало области в физических координатах Windows ({}, {}), физический размер {}×{}. Для точного клика без ручного пересчёта передавай пиксели снимка (0..{}, 0..{}) с \"coord_space\":\"image\" (или 0..1000 с \"coord_space\":\"normalized\") в computer input, либо точные физические координаты (x={}+u×{}/{}, y={}+v×{}/{}). Доступно только выбранное пользователем окно, а действия требуют подтверждения.",
                    image.width, image.height, region.x, region.y, region.width, region.height,
                    image.width.saturating_sub(1), image.height.saturating_sub(1),
                    region.x, region.width, image.width, region.y, region.height, image.height
                );
                parts.push(json!({"type":"text","text":context}));
            }
            parts.push(json!({"type":"image_url","image_url":{"url":image.data_url}}));
        }
        json!({"role":"user","content":parts})
    }
}

fn clean_png(url: &str) -> Result<Image, String> {
    let payload = url.strip_prefix(PREFIX).ok_or(INVALID_PNG)?;
    if payload.len() > MAX_PNG_BYTES.div_ceil(3) * 4 {
        return Err(INVALID_PNG.into());
    }
    let bytes = STANDARD.decode(payload).map_err(|_| INVALID_PNG)?;
    if bytes.len() > MAX_PNG_BYTES {
        return Err(INVALID_PNG.into());
    }
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_limits(png::Limits {
        bytes: 16 * 1024 * 1024,
    });
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let info = decoder.read_header_info().map_err(|_| INVALID_PNG)?;
    if !(1..=MAX_EDGE).contains(&info.width) || !(1..=MAX_EDGE).contains(&info.height) {
        return Err(INVALID_PNG.into());
    }
    let mut reader = decoder.read_info().map_err(|_| INVALID_PNG)?;
    if reader.info().animation_control.is_some() {
        return Err(INVALID_PNG.into());
    }
    let mut pixels = vec![0; reader.output_buffer_size().ok_or(INVALID_PNG)?];
    let frame = reader.next_frame(&mut pixels).map_err(|_| INVALID_PNG)?;
    reader.finish().map_err(|_| INVALID_PNG)?;
    pixels.truncate(frame.buffer_size());
    let color = flatten_alpha(&mut pixels, frame.color_type);
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, frame.width, frame.height);
        encoder.set_color(color);
        encoder.set_depth(frame.bit_depth);
        let mut writer = encoder.write_header().map_err(|_| INVALID_PNG)?;
        writer.write_image_data(&pixels).map_err(|_| INVALID_PNG)?;
        writer.finish().map_err(|_| INVALID_PNG)?;
    }
    if png.len() > MAX_PNG_BYTES {
        return Err(INVALID_PNG.into());
    }
    Ok(Image {
        data_url: format!("{PREFIX}{}", STANDARD.encode(png)),
        width: frame.width,
        height: frame.height,
        monitor: None,
        region: None,
    })
}

fn flatten_alpha(pixels: &mut Vec<u8>, color: png::ColorType) -> png::ColorType {
    let color = match color {
        png::ColorType::GrayscaleAlpha => png::ColorType::Grayscale,
        png::ColorType::Rgba => png::ColorType::Rgb,
        color => return color,
    };
    let channels = color.samples();
    let count = pixels.len() / (channels + 1);
    for pixel in 0..count {
        let input = pixel * (channels + 1);
        let alpha = u16::from(pixels[input + channels]);
        for channel in 0..channels {
            let sample = u16::from(pixels[input + channel]);
            pixels[pixel * channels + channel] =
                ((sample * alpha + 255 * (255 - alpha)) / 255) as u8;
        }
    }
    pixels.truncate(count * channels);
    color
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, text: &str) -> String {
        let mut png = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png, width, 1);
            encoder
                .add_text_chunk("private".into(), text.into())
                .unwrap();
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&vec![128; width as usize]).unwrap();
            writer.finish().unwrap();
        }
        format!("{PREFIX}{}", STANDARD.encode(png))
    }

    #[test]
    fn normalizes_a_valid_png_and_rejects_external_urls_and_truncation() {
        let url = png(1, "confidential metadata");
        let image = clean_png(&url).unwrap();
        let sanitized = STANDARD
            .decode(image.data_url.strip_prefix(PREFIX).unwrap())
            .unwrap();
        assert!(!sanitized.windows(4).any(|chunk| chunk == b"tEXt"));
        assert!(clean_png("https://example.com/image.png").is_err());
        assert!(clean_png(&url[..50]).is_err());
        assert!(clean_png(&png(MAX_EDGE + 1, "")).is_err());
    }

    #[test]
    fn builds_multipart_message_with_screen_coordinates_and_bounded_image_cost() {
        let mut image = clean_png(&png(4, "")).unwrap();
        image.monitor = Some(crate::computer::display::Monitor {
            id: "fixture".into(),
            primary: false,
            x: -40,
            y: 10,
            width: 8,
            height: 2,
        });
        let images = Images(vec![image]);
        let (px, py) = images
            .resolve_snapshot_point(crate::computer::input::CoordSpace::Image, 2, 0)
            .unwrap();
        assert_eq!((px, py), (-36, 10));
        let (nx, ny) = images
            .resolve_snapshot_point(crate::computer::input::CoordSpace::Normalized, 500, 500)
            .unwrap();
        assert_eq!((nx, ny), (-36, 11));
        let message = images.message("fixture", true);
        assert_eq!(message["content"][0]["text"], "fixture");
        assert!(message["content"][1]["text"]
            .as_str()
            .unwrap()
            .contains("x=-40+u×8/4"));
        assert_eq!(message["content"][2]["type"], "image_url");
        assert_eq!(
            images.message("fixture", false)["content"][1]["type"],
            "image_url"
        );
        assert_eq!(images.estimated_tokens(), 384);
    }

    #[test]
    fn flattens_hidden_pixels_under_alpha() {
        let mut pixels = vec![40, 100, 180, 0, 20, 200, 30, 255, 0, 0, 0, 128];
        assert_eq!(
            flatten_alpha(&mut pixels, png::ColorType::Rgba),
            png::ColorType::Rgb
        );
        assert_eq!(pixels, [255, 255, 255, 20, 200, 30, 127, 127, 127]);
    }
}
