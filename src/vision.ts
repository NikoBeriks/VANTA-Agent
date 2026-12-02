export type Monitor = { id: string; primary: boolean; x: number; y: number; width: number; height: number };
export type CaptureRegion = { x: number; y: number; width: number; height: number };
export type VisionInput = { data_url: string; monitor?: Monitor; region?: CaptureRegion };

export const maxImageAttachments = 2;
const maxSourceBytes = 12 * 1024 * 1024;
const maxEncodedChars = 4 * Math.ceil(2 * 1024 * 1024 / 3);

function jpegDimensions(bytes: DataView): [number, number] | undefined {
  let offset = 2;
  while (offset + 4 <= bytes.byteLength && bytes.getUint8(offset++) === 0xff) {
    while (offset < bytes.byteLength && bytes.getUint8(offset) === 0xff) offset += 1;
    if (offset + 3 > bytes.byteLength) break;
    const marker = bytes.getUint8(offset++);
    const segment = bytes.getUint16(offset);
    if (marker === 0xda || segment < 2 || offset + segment > bytes.byteLength) break;
    if ([0xc0, 0xc1, 0xc2].includes(marker) && segment >= 8) {
      return [bytes.getUint16(offset + 5), bytes.getUint16(offset + 3)];
    }
    offset += segment;
  }
}

function dimensions(buffer: ArrayBuffer): [number, number] | undefined {
  const bytes = new DataView(buffer);
  if (bytes.byteLength >= 24 && bytes.getUint32(0) === 0x89504e47
      && bytes.getUint32(4) === 0x0d0a1a0a && bytes.getUint32(12) === 0x49484452) {
    return [bytes.getUint32(16), bytes.getUint32(20)];
  }
  if (bytes.byteLength >= 4 && bytes.getUint16(0) === 0xffd8) {
    return jpegDimensions(bytes);
  }
}

export async function readVisionFile(file: File): Promise<VisionInput> {
  if (file.size > maxSourceBytes) throw new Error('Исходное изображение должно занимать до 12 МиБ');
  const resolution = dimensions(await file.arrayBuffer());
  if (!resolution || resolution.some((edge) => edge < 1 || edge > 8192) || resolution[0] * resolution[1] > 16_000_000) {
    throw new Error('Выберите PNG или JPEG размером до 16 мегапикселей');
  }
  const bitmap = await createImageBitmap(file);
  try {
    return { data_url: encodeVisionImage(bitmap, bitmap.width, bitmap.height) };
  } finally {
    bitmap.close();
  }
}

export function encodeVisionImage(source: CanvasImageSource, width: number, height: number): string {
  const canvas = document.createElement('canvas');
  const context = canvas.getContext('2d', { alpha: false });
  if (!context) throw new Error('Не удалось подготовить изображение');
  for (const edge of [1536, 1024, 768]) {
    const scale = Math.min(1, edge / Math.max(width, height));
    canvas.width = Math.max(1, Math.round(width * scale));
    canvas.height = Math.max(1, Math.round(height * scale));
    // Flatten transparency onto an opaque background before encoding the pixels.
    context.fillStyle = '#fff';
    context.fillRect(0, 0, canvas.width, canvas.height);
    context.drawImage(source, 0, 0, canvas.width, canvas.height);
    const data = canvas.toDataURL('image/png');
    if (data.startsWith('data:image/png;base64,') && data.length - 'data:image/png;base64,'.length <= maxEncodedChars) return data;
  }
  throw new Error('Не удалось уменьшить изображение до 2 МиБ');
}
