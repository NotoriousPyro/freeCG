export default defineNuxtRouteMiddleware(() => { checkSession(); });
function checkSession() { return true; }
