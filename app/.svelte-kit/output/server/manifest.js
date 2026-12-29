export const manifest = (() => {
function __memo(fn) {
	let value;
	return () => value ??= (value = fn());
}

return {
	app_dir: "_app",
	app_path: "_app",
	assets: new Set(["favicon.svg","third-party-notices.txt"]),
	mime_types: {".svg":"image/svg+xml",".txt":"text/plain"},
	client: {start:"_app/immutable/entry/start.DdeH5cnD.js",app:"_app/immutable/entry/app.CPieeTmH.js",imports:["_app/immutable/entry/start.DdeH5cnD.js","_app/immutable/entry/payload.DSmR2FwN.js","_app/immutable/chunks/R788qrqa.js","_app/immutable/chunks/Di6UZzNG.js","_app/immutable/chunks/Co7CuRgm.js","_app/immutable/chunks/caUPveUp.js","_app/immutable/chunks/DimHpTMa.js","_app/immutable/chunks/DfCojqcR.js","_app/immutable/chunks/Bbkvzshl.js","_app/immutable/entry/app.CPieeTmH.js"],stylesheets:[],fonts:[],uses_env_dynamic_public:false},
	
	nodes: [
		__memo(() => import('./nodes/0.js')),
		__memo(() => import('./nodes/1.js')),
		__memo(() => import('./nodes/8.js'))
	],
	remotes: {
		
	},
	routes: [
		{
			id: "/playground",
			pattern: /^\/playground\/?$/,
			params: [],
			page: { layouts: [0,], errors: [1,], leaf: 2 },
			endpoint: null
		}
	],
	prerendered_routes: new Set(["/","/dashboard","/licenses","/options","/redownloads"]),
	matchers: async () => {
		return {};
	},
	server_assets: {}
}
})();
