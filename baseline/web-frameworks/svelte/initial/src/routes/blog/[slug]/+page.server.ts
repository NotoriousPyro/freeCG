import { findPost } from '$lib/posts';
export async function load({ params }) { return findPost(params.slug); }
