import { n as noop, t as disallow_on_server } from "./functions.js";
// node_modules/@sveltejs/kit/src/runtime/app/navigation/server.js
var afterNavigate = noop;
disallow_on_server("disableScrollHandling", "()");
var goto = disallow_on_server("goto");
disallow_on_server("invalidate");
disallow_on_server("invalidateAll", "()");
var onNavigate = noop;
disallow_on_server("refreshAll", "()");
disallow_on_server("preloadCode");
disallow_on_server("preloadData");
disallow_on_server("pushState");
disallow_on_server("replaceState");
var snapshot = noop;
export { snapshot as i, goto as n, onNavigate as r, afterNavigate as t };

//# sourceMappingURL=navigation.js.map