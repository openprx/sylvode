import { config } from './commerce.js';
/** Upload-slot object names use the file UUID and the normalized extension. */
export function galleryUrl(value: unknown) {
	const { file_id, name } = config(value);
	if (
		typeof file_id !== 'string' ||
		!/^[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}$/i.test(file_id) ||
		typeof name !== 'string'
	)
		return '';
	const ext = /\.(png|jpe?g|gif|webp)$/i.exec(name)?.[1].toLowerCase();
	return ext ? `/api/v1/uploads/${file_id}.${ext === 'jpeg' ? 'jpg' : ext}` : '';
}
