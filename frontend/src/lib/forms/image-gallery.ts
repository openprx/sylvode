import { apiClient } from '#lib/api/client.js';
import { describeResult } from '#lib/i18n/describe.js';
import { translate } from './i18n.js';
export { galleryUrl } from './gallery-url.js';

export const galleryLimit = 12;

export async function uploadGalleryImage(project: string, file: File) {
	if (!['image/png', 'image/jpeg', 'image/webp', 'image/gif'].includes(file.type))
		throw new Error(translate('forms.commerce.imageType'));
	const bitmap = await createImageBitmap(file);
	const { width, height } = bitmap;
	bitmap.close();
	const slot = await apiClient.post<{
		file_id: string;
		content_type: string;
		upload_url: string;
		upload_token: string;
	}>(`/api/v1/projects/${encodeURIComponent(project)}/upload-slots`, {
		filename: file.name,
		size_bytes: file.size
	});
	if (slot.code !== 0 || !slot.data)
		throw new Error(describeResult(slot, translate('toast.uploadFail')));
	const result = await fetch(slot.data.upload_url, {
		method: 'PUT',
		headers: { 'Content-Type': slot.data.content_type, 'X-Upload-Token': slot.data.upload_token },
		body: file,
		credentials: 'omit',
		redirect: 'error'
	});
	const body = await result.json();
	if (!result.ok || body.code !== 0 || body.data?.file_id !== slot.data.file_id)
		throw new Error(describeResult(body, translate('toast.uploadFail')));
	return { file_id: slot.data.file_id, name: file.name, width, height };
}
