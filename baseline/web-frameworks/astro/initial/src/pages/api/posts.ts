import type { APIRoute } from 'astro';
export const GET: APIRoute = async () => new Response(render());
function render() { return '[]'; }
