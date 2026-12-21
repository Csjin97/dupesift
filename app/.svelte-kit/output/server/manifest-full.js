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
	client: {start:"_app/immutable/entry/start.C9HkcFSY.js",app:"_app/immutable/entry/app.0Md_3kqn.js",imports:["_app/immutable/entry/start.C9HkcFSY.js","_app/immutable/entry/payload.DSmR2FwN.js","_app/immutable/chunks/R788qrqa.js","_app/immutable/chunks/DcTnz6mr.js","_app/immutable/chunks/FoHkONM1.js","_app/immutable/chunks/B8IXTuDB.js","_app/immutable/chunks/Db0v9gpW.js","_app/immutable/chunks/DfCojqcR.js","_app/immutable/chunks/Bbkvzshl.js","_app/immutable/entry/app.0Md_3kqn.js"],stylesheets:[],fonts:[],uses_env_dynamic_public:false},
	
	nodes: [
		__memo(() => import('./nodes/0.js')),
		__memo(() => import('./nodes/1.js')),
		__memo(() => import('./nodes/2.js')),
		__memo(() => import('./nodes/3.js')),
		__memo(() => import('./nodes/4.js')),
		__memo(() => import('./nodes/5.js')),
		__memo(() => import('./nodes/6.js')),
		__memo(() => import('./nodes/7.js')),
		__memo(() => import('./nodes/8.js'))
	],
	remotes: {
		
	},
	routes: [
		{
			id: "/(app)",
			pattern: /^\/$/,
			params: [],
			page: { layouts: [0,2,], errors: [1,,], leaf: 3 },
			endpoint: null
		},
		{
			id: "/(app)/dashboard",
			pattern: /^\/dashboard\/?$/,
			params: [],
			page: { layouts: [0,2,], errors: [1,,], leaf: 4 },
			endpoint: null
		},
		{
			id: "/(app)/licenses",
			pattern: /^\/licenses\/?$/,
			params: [],
			page: { layouts: [0,2,], errors: [1,,], leaf: 5 },
			endpoint: null
		},
		{
			id: "/(app)/options",
			pattern: /^\/options\/?$/,
			params: [],
			page: { layouts: [0,2,], errors: [1,,], leaf: 6 },
			endpoint: null
		},
		{
			id: "/playground",
			pattern: /^\/playground\/?$/,
			params: [],
			page: { layouts: [0,], errors: [1,], leaf: 8 },
			endpoint: null
		},
		{
			id: "/(app)/redownloads",
			pattern: /^\/redownloads\/?$/,
			params: [],
			page: { layouts: [0,2,], errors: [1,,], leaf: 7 },
			endpoint: null
		}
	],
	prerendered_routes: new Set([]),
	matchers: async () => {
		return {};
	},
	server_assets: {}
}
})();
