import { f as attr, p as clsx, r as bind_props, t as attr_class } from "./server2.js";
import { A as IpcValidationError, B as validateClusterChanges, F as validateBackupList, G as validateClusterTabCounts, H as validateClusterPage, I as validateBootstrapState, J as validateDeleteResult, K as validateComparisonEvidence, L as validateBrowseDirectory, M as parseWireErrorBody, N as validateActionResult, P as validateActionResultArray, Q as validateFolderStatArray, R as validateCancelRestoreResult, U as validateClusterStats, V as validateClusterLocation, W as validateClusterSummaryArray, X as validateEngineStatus, Y as validateDeleteResultArray, Z as validateFailedTaskArray, at as validateOperationArtifactPreview, c as translateServerError, ct as validateRedownloadCount, dt as validateRestorePreview, et as validateKept, f as safeStorageGet, ft as validateRestoreRequestResult, gt as validateUndoResultArray, ht as validateUndoResult, i as formatTime, it as validateOperationArtifactCleanupResult, j as PRODUCT_ID, lt as validateRedownloads, mt as validateStringResponse, nt as validateMissingHolds, o as t, ot as validatePingVersion, pt as validateReviewPairDecisionArray, q as validateCrossGroupConflictArray, r as formatNumber, rt as validateOperationArtifactArray, s as translateCode, st as validateProgressSnapshot, tt as validateLearnedEmbeddingsCleared, ut as validateRelocationSuggestion, z as validateClipOverlapArray } from "./i18n.js";
// src/lib/ipc/error-response.ts
async function parseServerErrorResponse(res, options) {
	let rawText = "";
	try {
		rawText = await res.text();
	} catch {
		return { message: void 0 };
	}
	if (!rawText || !rawText.trim()) return { message: void 0 };
	try {
		const body = parseWireErrorBody(JSON.parse(rawText));
		return {
			message: translateServerError(body.code, body.params) ?? body.error ?? body.detail,
			code: body.code,
			params: body.params
		};
	} catch {
		return { message: options?.allowPlainTextFallback ? rawText : void 0 };
	}
}
// src/lib/model/delete-messages.ts
var REJECT_KEY_MAP = {
	NONE_SELECTED: "delete_messages.none_selected",
	UNKNOWN_MEMBER: "delete_messages.unknown_member",
	DELETE_ALL: "delete_messages.delete_all",
	BEST_UNCONFIRMED: "delete_messages.best_unconfirmed",
	CROSS_VOLUME: "delete_messages.cross_volume",
	SYMLINK_PRIVILEGE: "delete_messages.symlink_privilege",
	FS_UNSUPPORTED: "delete_messages.fs_unsupported",
	NOT_REDOWNLOADED: "delete_messages.not_redownloaded",
	LINK_REPLACE_FAILED: "delete_messages.link_replace_failed"
};
var WARN_KEY_MAP = {
	DELETE_BEST: "delete_messages.delete_best",
	PERMANENT: "delete_messages.permanent"
};
function deleteRejectedFallback() {
	return t("delete_messages.delete_rejected_fallback");
}
function rejectMessage(code) {
	return t(REJECT_KEY_MAP[code]);
}
function warnMessage(code) {
	return t(WARN_KEY_MAP[code]);
}
function isRejectCode(code) {
	return code in REJECT_KEY_MAP;
}
function wireRejectMessage(code) {
	return isRejectCode(code) ? rejectMessage(code) : null;
}
function daemonVersionMismatchLabel(daemonVersion) {
	return t("delete_messages.version_mismatch_label", { version: daemonVersion });
}
function daemonGateBlockMessage(cmd, daemonVersion, appVersion) {
	return t("delete_messages.gate_block", {
		cmd,
		daemonVersion,
		appVersion
	});
}
function interpretPong(protocolVersion, product = PRODUCT_ID) {
	const result = {
		ok: true,
		protocolVersion,
		compatible: product === "dupesift" && protocolVersion === 76
	};
	if (product !== null && product !== "dupesift") result.foreignProduct = product;
	return result;
}
function statusLabel(result) {
	if (!result.ok) return t("daemon.offline");
	if (result.foreignProduct !== void 0) return t("daemon.foreign_product", { product: result.foreignProduct });
	return result.compatible ? t("daemon.online", { version: result.protocolVersion }) : daemonVersionMismatchLabel(result.protocolVersion);
}
function statusClass(result, attempted = true) {
	if (!attempted && !result.ok) return "status--pending";
	return result.ok && result.compatible ? "status--ok" : "status--bad";
}
var GATE_EXEMPT_COMMANDS = /* @__PURE__ */ new Set([
	"ping_daemon",
	"reveal_in_folder",
	"open_folder"
]);
function isGateExempt(cmd) {
	return GATE_EXEMPT_COMMANDS.has(cmd);
}
function gateCommand(cmd, last) {
	if (!last.ok || last.compatible || isGateExempt(cmd)) return null;
	if (last.foreignProduct !== void 0) return t("daemon.foreign_gate_block", {
		cmd,
		product: last.foreignProduct
	});
	return daemonGateBlockMessage(cmd, last.protocolVersion, 76);
}
// src/lib/ipc/rpc.ts
var lastPing = {
	ok: false,
	error: t("app_shell.ping_before")
};
var pingAttempted = false;
var initialPing = null;
var AUTH_TOKEN_KEY = "dupesift_api_token";
var AUTH_REQUIRED_EVENT = "dupesift-auth-required";
var AUTH_RESTORED_EVENT = "dupesift-auth-restored";
var AUTH_CHANNEL_NAME = "dupesift-auth";
var AUTH_RESTORED_MESSAGE = "restored";
var authChannel;
var authRestoredGeneration = 0;
function sharedAuthChannel() {
	if (authChannel !== void 0) return authChannel;
	authChannel = typeof BroadcastChannel === "undefined" ? null : new BroadcastChannel(AUTH_CHANNEL_NAME);
	authChannel?.unref?.();
	authChannel?.addEventListener("message", (event) => {
		if (event.data === AUTH_RESTORED_MESSAGE) dispatchAuthRestored();
	});
	return authChannel;
}
function dispatchAuthRestored() {
	authRestoredGeneration++;
	if (typeof window !== "undefined") window.dispatchEvent(new CustomEvent(AUTH_RESTORED_EVENT));
}
function onAuthRestored(listener) {
	if (typeof window === "undefined") return () => {};
	sharedAuthChannel();
	window.addEventListener(AUTH_RESTORED_EVENT, listener);
	return () => window.removeEventListener(AUTH_RESTORED_EVENT, listener);
}
function onAuthRequired(listener) {
	if (typeof window === "undefined") return () => {};
	window.addEventListener(AUTH_REQUIRED_EVENT, listener);
	return () => window.removeEventListener(AUTH_REQUIRED_EVENT, listener);
}
function getAuthToken() {
	return safeStorageGet(AUTH_TOKEN_KEY);
}
var SAFE_READ_COMMANDS = /* @__PURE__ */ new Set([
	"ping_daemon",
	"get_settings",
	"daemon_progress",
	"engine_status",
	"list_clusters",
	"cluster_changes",
	"cluster_locate",
	"cluster_stats",
	"cluster_tab_counts",
	"folder_stats",
	"failed_tasks",
	"partial_overlaps",
	"cross_group_conflicts",
	"operation_artifact_list",
	"list_redownloads",
	"count_redownloads",
	"list_missing_holds",
	"list_directories",
	"list_hwaccel_devices",
	"comparison_evidence",
	"review_pair_decisions"
]);
async function invokeSafe(cmd, args, options) {
	if (!pingAttempted && !isGateExempt(cmd)) {
		initialPing ??= pingDaemon();
		await initialPing;
	}
	const blocked = gateCommand(cmd, lastPing);
	if (blocked !== null) throw new Error(blocked);
	const resolveSignal = () => {
		const timeoutSignal = cmd === "daemon_progress" || cmd === "engine_status" || cmd === "comparison_evidence" ? AbortSignal.timeout(15e3) : void 0;
		if (options?.signal && timeoutSignal) return AbortSignal.any([options.signal, timeoutSignal]);
		return options?.signal ?? timeoutSignal;
	};
	const request = async () => {
		const headers = {
			"Content-Type": "application/json",
			"X-dupesift-Request": "1"
		};
		const token = getAuthToken();
		if (token) headers["Authorization"] = `Bearer ${token}`;
		return fetch(`/api/rpc/${cmd}`, {
			method: "POST",
			headers,
			body: JSON.stringify(args ?? {}),
			signal: resolveSignal()
		});
	};
	if (typeof window !== "undefined") sharedAuthChannel();
	const generationAtRequest = authRestoredGeneration;
	let res = await request();
	if (res.status === 401 && SAFE_READ_COMMANDS.has(cmd) && typeof window !== "undefined") {
		if (authRestoredGeneration === generationAtRequest) await waitForAuthRestoration(options?.signal);
		res = await request();
	}
	for (let attempt = 0; !res.ok; attempt += 1) {
		if (res.status === 401) {
			dispatchAuthRequired();
			throw new Error(t("rpc.auth_required"));
		}
		const parsed = await parseServerErrorResponse(res, { allowPlainTextFallback: true });
		const delay = BUSY_RETRY_DELAYS_MS[attempt];
		if (delay !== void 0 && SAFE_READ_COMMANDS.has(cmd) && parsed.code?.startsWith("busy.")) {
			await sleepUnlessAborted(delay, options?.signal);
			res = await request();
			continue;
		}
		const err = new Error(parsed.message ?? `HTTP ${res.status}`);
		if (parsed.code) err.code = parsed.code;
		throw err;
	}
	return await res.json();
}
var BUSY_RETRY_DELAYS_MS = [250, 1e3];
function sleepUnlessAborted(ms, signal) {
	return new Promise((resolve, reject) => {
		if (signal?.aborted) {
			reject(signal.reason ?? new DOMException("The operation was aborted.", "AbortError"));
			return;
		}
		const timer = setTimeout(() => {
			signal?.removeEventListener("abort", aborted);
			resolve();
		}, ms);
		const aborted = () => {
			clearTimeout(timer);
			reject(signal?.reason ?? new DOMException("The operation was aborted.", "AbortError"));
		};
		signal?.addEventListener("abort", aborted, { once: true });
	});
}
var pendingAuthWaitCancels = /* @__PURE__ */ new Set();
function cancelPendingAuthWaits() {
	for (const cancel of [...pendingAuthWaitCancels]) cancel();
}
function dispatchAuthRequired() {
	if (typeof window !== "undefined") window.dispatchEvent(new CustomEvent(AUTH_REQUIRED_EVENT));
}
function waitForAuthRestoration(signal) {
	return new Promise((resolve, reject) => {
		const cleanup = () => {
			pendingAuthWaitCancels.delete(aborted);
			window.removeEventListener(AUTH_RESTORED_EVENT, restored);
			signal?.removeEventListener("abort", aborted);
		};
		const restored = () => {
			cleanup();
			resolve();
		};
		const aborted = () => {
			cleanup();
			reject(signal?.reason ?? new DOMException("The operation was aborted.", "AbortError"));
		};
		pendingAuthWaitCancels.add(aborted);
		sharedAuthChannel();
		window.addEventListener(AUTH_RESTORED_EVENT, restored, { once: true });
		signal?.addEventListener("abort", aborted, { once: true });
		if (signal?.aborted) {
			aborted();
			return;
		}
		dispatchAuthRequired();
	});
}
async function pingDaemon() {
	try {
		const raw = await invokeSafe("ping_daemon");
		const ping = validatePingVersion("ping_daemon", raw);
		lastPing = interpretPong(ping.protocolVersion, ping.product);
	} catch (err) {
		lastPing = {
			ok: false,
			error: String(err)
		};
	}
	pingAttempted = true;
	return lastPing;
}
async function listDirectories(path) {
	const raw = await invokeSafe("list_directories", { path });
	const wire = validateBrowseDirectory("list_directories", raw);
	return {
		currentPath: wire.current_path,
		parentPath: wire.parent_path,
		basePath: wire.base_path,
		entries: wire.entries.map((entry) => ({
			name: entry.name,
			path: entry.path,
			hasSubdirs: entry.has_subdirs
		})),
		exists: wire.exists,
		readable: wire.readable,
		error: wire.error,
		code: wire.code,
		params: wire.params
	};
}
function registerWebFolderPicker(handler) {}
async function rescanDirectory(path) {
	return validateStringResponse("rescan_directory", await invokeSafe("rescan_directory", { path }));
}
async function forceRescanDirectory(path) {
	return validateStringResponse("force_rescan_directory", await invokeSafe("force_rescan_directory", { path }));
}
async function forceRescanPaths(paths) {
	if (paths.length === 0) return [];
	const results = validateActionResultArray("force_rescan_paths", await invokeSafe("force_rescan_paths", { paths: [...paths] }));
	if (results.length !== paths.length) throw new IpcValidationError("force_rescan_paths", "length", results.length);
	return results;
}
async function runCommand(command) {
	return validateStringResponse("run_command", await invokeSafe("run_command", { command }));
}
// src/lib/ipc/bootstrap.ts
var BootstrapError = class extends Error {
	status;
	code;
	params;
	constructor(status, message, code, params) {
		super(message ?? t("bootstrap.request_failed"));
		this.status = status;
		this.code = code;
		this.params = params;
	}
};
async function bootstrapRequest(action, signal, body, token = getAuthToken()) {
	const response = await fetch(`/api/bootstrap/${action}`, {
		method: action === "state" ? "GET" : "POST",
		headers: {
			...token ? { Authorization: `Bearer ${token}` } : {},
			...body ? { "Content-Type": "application/json" } : {},
			"X-dupesift-Request": "1"
		},
		body: body ? JSON.stringify(body) : void 0,
		signal
	});
	if (!response.ok) {
		const parsed = await parseServerErrorResponse(response);
		throw new BootstrapError(response.status, parsed.message, parsed.code, parsed.params);
	}
	if (action !== "state") return null;
	return parseBootstrapJson(response, validateBootstrapState, "bootstrap/state");
}
async function backupsListRequest(signal, token = getAuthToken()) {
	const response = await fetch("/api/bootstrap/backups", {
		method: "GET",
		headers: {
			...token ? { Authorization: `Bearer ${token}` } : {},
			"X-dupesift-Request": "1"
		},
		signal
	});
	if (!response.ok) {
		const parsed = await parseServerErrorResponse(response);
		throw new BootstrapError(response.status, parsed.message, parsed.code, parsed.params);
	}
	return parseBootstrapJson(response, validateBackupList, "bootstrap/backups");
}
async function backupPreviewRequest(name, signal, token = getAuthToken()) {
	const response = await fetch("/api/bootstrap/backups/preview", {
		method: "POST",
		headers: {
			...token ? { Authorization: `Bearer ${token}` } : {},
			"Content-Type": "application/json",
			"X-dupesift-Request": "1"
		},
		body: JSON.stringify({ name }),
		signal
	});
	if (!response.ok) {
		const parsed = await parseServerErrorResponse(response);
		throw new BootstrapError(response.status, parsed.message, parsed.code, parsed.params);
	}
	return parseBootstrapJson(response, validateRestorePreview, "bootstrap/backups/preview");
}
async function backupRestoreRequest(name, acceptLostUndo, signal, token = getAuthToken()) {
	const response = await fetch("/api/bootstrap/backups/restore", {
		method: "POST",
		headers: {
			...token ? { Authorization: `Bearer ${token}` } : {},
			"Content-Type": "application/json",
			"X-dupesift-Request": "1"
		},
		body: JSON.stringify({
			name,
			accept_lost_undo: acceptLostUndo
		}),
		signal
	});
	if (!response.ok) {
		const parsed = await parseServerErrorResponse(response);
		throw new BootstrapError(response.status, parsed.message, parsed.code, parsed.params);
	}
	return parseBootstrapJson(response, validateRestoreRequestResult, "bootstrap/backups/restore");
}
async function backupCancelRestoreRequest(signal, token = getAuthToken()) {
	const response = await fetch("/api/bootstrap/backups/cancel", {
		method: "POST",
		headers: {
			...token ? { Authorization: `Bearer ${token}` } : {},
			"X-dupesift-Request": "1"
		},
		signal
	});
	if (!response.ok) {
		const parsed = await parseServerErrorResponse(response);
		throw new BootstrapError(response.status, parsed.message, parsed.code, parsed.params);
	}
	return parseBootstrapJson(response, validateCancelRestoreResult, "bootstrap/backups/cancel");
}
async function parseBootstrapJson(response, validate, cmd) {
	const value = await response.json();
	try {
		return validate(cmd, value);
	} catch (err) {
		if (err instanceof IpcValidationError) throw new Error(t("bootstrap.invalid_response"));
		throw err;
	}
}
// src/lib/data/rpc-datasource.ts
var REVIEW_DECISION_FROM_WIRE = {
	NotDuplicate: "not_duplicate",
	KeepBoth: "keep_both",
	Hold: "hold"
};
var REVIEW_DECISION_TO_WIRE = {
	not_duplicate: "NotDuplicate",
	keep_both: "KeepBoth",
	hold: "Hold"
};
function mapTrust(trust) {
	switch (trust) {
		case "Exact": return "EXACT";
		case "VeryLikely": return "VERY_LIKELY";
		case "Possible": return "POSSIBLE";
	}
}
function mapReviewStatus(status) {
	switch (status) {
		case "Unreviewed": return "UNREVIEWED";
		case "Hold": return "HOLD";
		case "Done": return "DONE";
	}
}
function mapLowerReviewStatus(status) {
	switch (status) {
		case "unreviewed": return "UNREVIEWED";
		case "hold": return "HOLD";
		case "done": return "DONE";
	}
}
function toWireReview(review) {
	return review ? review.toLowerCase() : null;
}
function toWireTrust(trust) {
	switch (trust) {
		case "EXACT": return "Exact";
		case "VERY_LIKELY": return "VeryLikely";
		case "POSSIBLE": return "Possible";
	}
}
function toFileEntry(detail) {
	return {
		fileId: detail.file_id,
		path: detail.path,
		sizeBytes: detail.size_bytes,
		width: detail.width ?? 0,
		height: detail.height ?? 0,
		durationMs: detail.duration_ms ?? 0,
		bitrateBps: detail.bitrate_bps ?? 0,
		codec: detail.codec ?? "",
		container: detail.container ?? "",
		thumbnailUrl: detail.thumbnail ?? null,
		thumbnailRevision: detail.thumbnail_revision
	};
}
function toClusterMember(detail) {
	return {
		...toFileEntry(detail.file),
		trust: mapTrust(detail.trust),
		groupId: detail.group_id,
		extraSimilarCount: detail.extra_similar_count
	};
}
function formatDeleteCompletedDetail(params) {
	const trashed = Number(params.trashed ?? "0");
	const permanentlyDeleted = Number(params.permanently_deleted ?? "0");
	const alreadyAbsent = Number(params.already_absent ?? "0");
	const failed = Number(params.failed ?? "0");
	const trashUnavailable = params.trash_unavailable === "true";
	const linkCreated = params.link_created === "true";
	const parts = [];
	if (trashed > 0) parts.push(t("delete_messages.completed_trashed", { count: trashed }));
	if (permanentlyDeleted > 0) parts.push(t(trashUnavailable ? "delete_messages.completed_permanent_trash_unavailable" : "delete_messages.completed_permanent", { count: permanentlyDeleted }));
	if (alreadyAbsent > 0) parts.push(t("delete_messages.completed_already_absent", { count: alreadyAbsent }));
	if (linkCreated) parts.push(t("delete_messages.completed_link_created"));
	if (parts.length === 0) return void 0;
	const failedSuffix = failed > 0 ? t("delete_messages.completed_failed_suffix", { count: failed }) : "";
	return t("delete_messages.completed_summary", {
		parts: parts.join(", "),
		failedSuffix
	});
}
function toDeleteOutcome(result) {
	const detail = (result.code === "DELETE_FILES_COMPLETED" ? formatDeleteCompletedDetail(result.params) : translateCode("delete_messages", result.code, result.params)) ?? (result.detail === "" && result.reject_code !== null ? wireRejectMessage(result.reject_code) ?? deleteRejectedFallback() : result.detail);
	return {
		ok: result.ok,
		removedFileIds: result.removed_file_ids,
		reclaimedBytes: result.reclaimed_bytes,
		detail,
		rejectCode: result.reject_code,
		...result.batch_id !== null ? { batchId: result.batch_id } : {},
		...result.code !== null ? { code: result.code } : {},
		...result.params && Object.keys(result.params).length > 0 ? { params: result.params } : {}
	};
}
function toCrossGroupConflict(conflict) {
	return {
		fileId: conflict.file_id,
		path: conflict.path,
		memberships: conflict.memberships.map((m) => ({
			groupId: m.group_id,
			trust: mapTrust(m.trust),
			isBest: m.is_best
		}))
	};
}
function toCluster(summary) {
	return {
		clusterId: summary.cluster_id,
		representativeTrust: mapTrust(summary.representative_trust),
		bestFileId: summary.best_file_id,
		members: summary.members.map(toClusterMember),
		introOutro: summary.intro_outro,
		reviewStatus: mapReviewStatus(summary.review_status),
		origin: summary.origin,
		learnedGrades: summary.learned_grades.map((pair) => ({
			fileA: pair.file_a,
			fileB: pair.file_b,
			grade: pair.grade
		})),
		groupBest: summary.group_best.map((entry) => ({
			groupId: entry.group_id,
			byMode: { ...entry.by_mode },
			reasonByMode: { ...entry.reason_by_mode }
		}))
	};
}
function toCounts(counts) {
	return {
		all: counts.all,
		exact: counts.exact,
		veryLikely: counts.very_likely,
		possible: counts.possible,
		unreviewed: counts.unreviewed,
		hold: counts.hold,
		done: counts.done
	};
}
function clusterFilter(query) {
	return {
		trust: query.trust ? toWireTrust(query.trust) : null,
		review: toWireReview(query.review),
		...query.search ? { search: query.search } : {},
		...query.sort ? { sort: query.sort } : {}
	};
}
var RpcDataSource = class {
	async listMissingHolds() {
		return validateMissingHolds("list_missing_holds", await invokeSafe("list_missing_holds")).map((row) => ({
			dirKey: row.dir_key,
			dirPath: row.dir_path,
			fileCount: row.file_count,
			revision: row.revision,
			firstSeenAt: row.first_seen_at,
			lastSeenAt: row.last_seen_at,
			lastOnlineAt: row.last_online_at
		}));
	}
	async resolveMissingHold(dirKey, revision, action) {
		validateStringResponse("resolve_missing_hold", await invokeSafe("resolve_missing_hold", {
			dir_key: dirKey,
			revision,
			action
		}));
	}
	async listRedownloads() {
		return validateRedownloads("list_redownloads", await invokeSafe("list_redownloads")).map((row) => ({
			fileId: row.file_id,
			path: row.path,
			sizeBytes: row.size_bytes,
			deletedAt: row.deleted_at,
			deletedPath: row.deleted_path
		}));
	}
	async countRedownloads() {
		return validateRedownloadCount("count_redownloads", await invokeSafe("count_redownloads"));
	}
	async deleteRedownloaded(fileIds, permanent) {
		return toDeleteOutcome(validateDeleteResult("delete_redownloaded", await invokeSafe("delete_redownloaded", {
			file_ids: [...fileIds],
			permanent
		})));
	}
	async keepRedownloads(fileIds) {
		return validateKept(await invokeSafe("keep_redownloads", { file_ids: [...fileIds] }));
	}
	async undoKeepRedownloads(token) {
		const cmd = "undo_keep_redownloads";
		validateStringResponse(cmd, await invokeSafe(cmd, { undo_token: token }));
	}
	async engineStatus() {
		return validateEngineStatus(await invokeSafe("engine_status"));
	}
	async countClusters(trust, review, search) {
		const raw = await invokeSafe("cluster_stats", {
			trust: trust ? toWireTrust(trust) : null,
			review: toWireReview(review),
			...search ? { search } : {}
		});
		return validateClusterStats("cluster_stats", raw).cluster_count;
	}
	async clusterTabCounts(trust, review) {
		const raw = await invokeSafe("cluster_tab_counts", {
			trust: trust ? toWireTrust(trust) : null,
			review: toWireReview(review)
		});
		return toCounts(validateClusterTabCounts("cluster_tab_counts", raw));
	}
	async listClusters(query) {
		const { onView } = query;
		const withView = Boolean(onView && query.review !== void 0);
		const raw = await invokeSafe("list_clusters", {
			...clusterFilter(query),
			limit: query.limit,
			offset: query.offset,
			...withView ? { with_view: true } : {}
		});
		if (withView && !Array.isArray(raw)) {
			const { items, ...view } = validateClusterPage(raw);
			const rows = items.map(toCluster);
			if (rows.length !== Math.min(query.limit, Math.max(0, view.total - query.offset)) || rows.some((row) => !row.members.length || !Number.isSafeInteger(row.clusterId) || row.clusterId < 1)) throw new Error("Invalid cluster page");
			onView?.(view);
			return rows;
		}
		return validateClusterSummaryArray("list_clusters", raw).map(toCluster).filter((cluster) => cluster.members.length > 0);
	}
	async clusterChanges(query, base, limit) {
		const change = validateClusterChanges(await invokeSafe("cluster_changes", {
			...clusterFilter(query),
			base_token: base,
			...limit !== void 0 ? { limit } : {}
		}));
		if (change.kind !== "delta") return change;
		return {
			...change,
			counts: toCounts(change.counts),
			upserts: change.upserts.map(({ index, summary }) => ({
				index,
				summary: toCluster(summary)
			}))
		};
	}
	async clusterLocate(groupId, reviews) {
		const located = validateClusterLocation(await invokeSafe("cluster_locate", {
			groupId,
			reviews: reviews.map((review) => review.toLowerCase())
		}));
		if (located === null) return null;
		return {
			review: mapLowerReviewStatus(located.review),
			index: located.index,
			total: located.total,
			token: located.token,
			revision: located.revision
		};
	}
	async setReviewDecision(fileIds, decision) {
		validateStringResponse("set_review_decision", await invokeSafe("set_review_decision", {
			file_ids: [...fileIds],
			decision
		}));
	}
	async clearReviewDecision(fileIds) {
		validateStringResponse("clear_review_decision", await invokeSafe("clear_review_decision", { file_ids: [...fileIds] }));
	}
	async bulkSetReviewDecision(groups, decision) {
		validateStringResponse("bulk_set_review_decision", await invokeSafe("bulk_set_review_decision", {
			groups: groups.map((ids) => [...ids]),
			decision
		}));
	}
	async bulkClearReviewDecision(groups) {
		validateStringResponse("bulk_clear_review_decision", await invokeSafe("bulk_clear_review_decision", { groups: groups.map((ids) => [...ids]) }));
	}
	async reviewPairDecisions(groups) {
		const raw = await invokeSafe("review_pair_decisions", { groups: groups.map((ids) => [...ids]) });
		return validateReviewPairDecisionArray("review_pair_decisions", raw).map((pair) => ({
			fileA: pair.file_a,
			fileB: pair.file_b,
			decision: REVIEW_DECISION_FROM_WIRE[pair.decision]
		}));
	}
	async restoreReviewDecisions(groups, decisions) {
		validateStringResponse("restore_review_decisions", await invokeSafe("restore_review_decisions", {
			groups: groups.map((ids) => [...ids]),
			decisions: decisions.map((pair) => ({
				file_a: pair.fileA,
				file_b: pair.fileB,
				decision: REVIEW_DECISION_TO_WIRE[pair.decision]
			}))
		}));
	}
	async clearLearnedEmbeddings() {
		const raw = await invokeSafe("clear_learned_embeddings");
		return validateLearnedEmbeddingsCleared("clear_learned_embeddings", raw);
	}
	async relocateFolder(oldPath, newPath, apply) {
		const raw = await invokeSafe("relocate_folder", {
			old: oldPath,
			new: newPath,
			apply
		});
		const wire = validateActionResult("relocate_folder", raw);
		if (!wire.accepted) return {
			accepted: false,
			code: wire.code
		};
		const expectedCode = apply ? "RELOCATE_APPLIED" : "RELOCATE_PREVIEW";
		if (wire.code !== expectedCode) throw new IpcValidationError("relocate_folder", "code", wire.code);
		return {
			accepted: true,
			applied: apply,
			files: parseNonNegativeDecimalParam("relocate_folder", "params.files", wire.params.files),
			staging: parseNonNegativeDecimalParam("relocate_folder", "params.staging", wire.params.staging)
		};
	}
	async suggestRelocation(newPath) {
		const raw = await invokeSafe("suggest_relocation", { new: newPath });
		const wire = validateRelocationSuggestion("suggest_relocation", raw);
		if (wire.code === "RELOCATE_NO_SUGGESTION") return { suggested: false };
		return {
			suggested: true,
			oldPath: wire.old,
			matched: wire.matched,
			sampled: wire.sampled
		};
	}
	async listBackups(signal) {
		const wire = await backupsListRequest(signal ?? AbortSignal.timeout(15e3));
		return {
			backups: wire.backups.map((b) => ({
				name: b.name,
				kind: b.kind,
				createdAt: b.created_at,
				sizeBytes: b.size_bytes,
				schemaVersion: b.schema_version,
				restorable: b.restorable
			})),
			pendingRestore: wire.pending_restore ? {
				name: wire.pending_restore.name,
				requestedAt: wire.pending_restore.requested_at
			} : null,
			lastRestore: wire.last_restore ? {
				name: wire.last_restore.name,
				ok: wire.last_restore.ok,
				code: wire.last_restore.code,
				reason: wire.last_restore.reason,
				finishedAt: wire.last_restore.finished_at,
				beforeRestore: wire.last_restore.before_restore
			} : null
		};
	}
	async previewRestore(name, signal) {
		return toRestorePreview(await backupPreviewRequest(name, signal ?? AbortSignal.timeout(15e3)));
	}
	async requestRestore(name, acceptLostUndo = false, signal) {
		const wire = await backupRestoreRequest(name, acceptLostUndo, signal ?? AbortSignal.timeout(15e3));
		return {
			...toRestorePreview(wire),
			restartRequired: wire.restart_required
		};
	}
	async cancelRestore(signal) {
		return { cancelled: (await backupCancelRestoreRequest(signal ?? AbortSignal.timeout(15e3))).cancelled };
	}
	thumbnailUrl(fileId, revision, timestampMs) {
		let query = "";
		if (revision !== void 0 && revision !== "") query = `rev=${encodeURIComponent(revision)}`;
		if (timestampMs !== void 0) {
			if (!Number.isSafeInteger(timestampMs) || timestampMs < 0) return null;
			query = query ? `${query}&timestamp_ms=${timestampMs}` : `timestamp_ms=${timestampMs}`;
		}
		return query ? `/api/thumbnail/${fileId}?${query}` : `/api/thumbnail/${fileId}`;
	}
	async fetchThumbnail(fileId, _signal, revision, timestampMs) {
		return this.thumbnailUrl(fileId, revision, timestampMs);
	}
	async comparisonEvidence(leftFileId, rightFileId, signal) {
		const raw = await invokeSafe("comparison_evidence", {
			left_file_id: leftFileId,
			right_file_id: rightFileId
		}, { signal });
		const wire = validateComparisonEvidence("comparison_evidence", raw, [leftFileId, rightFileId]);
		if (wire === null) return null;
		return {
			left: {
				fileId: wire.left.file_id,
				timestampMs: wire.left.timestamp_ms,
				thumbnailRevision: wire.left.thumbnail_revision
			},
			right: {
				fileId: wire.right.file_id,
				timestampMs: wire.right.timestamp_ms,
				thumbnailRevision: wire.right.thumbnail_revision
			},
			kind: wire.kind,
			alignment: wire.alignment ? {
				leftEndMs: wire.alignment.left_end_ms,
				rightEndMs: wire.alignment.right_end_ms,
				matchedScenes: wire.alignment.matched_scenes,
				clipScenes: wire.alignment.clip_scenes
			} : void 0,
			segments: wire.segments.map((s) => ({
				leftStartMs: s.left_start_ms,
				leftEndMs: s.left_end_ms,
				rightStartMs: s.right_start_ms,
				rightEndMs: s.right_end_ms,
				matchedScenes: s.matched_scenes,
				totalScenes: s.total_scenes,
				introOutro: s.intro_outro
			})),
			summary: {
				pictureSource: wire.summary.picture_source,
				matchedScenes: wire.summary.matched_scenes,
				totalScenes: wire.summary.total_scenes,
				audioStatus: wire.summary.audio_status,
				...wire.summary.audio_similarity_x1000 !== void 0 && wire.summary.audio_similarity_x1000 !== null ? { audioSimilarityX1000: wire.summary.audio_similarity_x1000 } : {},
				continuity: wire.summary.continuity,
				maxGapMs: wire.summary.max_gap_ms,
				staticBackgroundCaution: wire.summary.static_background_caution
			},
			differingScenes: wire.differing_scenes.map((sample) => ({
				leftTimestampMs: sample.left_timestamp_ms,
				rightTimestampMs: sample.right_timestamp_ms,
				leftThumbnailRevision: sample.left_thumbnail_revision,
				rightThumbnailRevision: sample.right_thumbnail_revision
			}))
		};
	}
	async folderStats() {
		const raw = await invokeSafe("folder_stats", {});
		return validateFolderStatArray("folder_stats", raw).map((w) => ({
			rootPath: w.root_path,
			lastScanAt: w.last_scan_at,
			filesSeen: w.files_seen,
			bytesSeen: w.bytes_seen
		}));
	}
	async clusterReclaimableBytes() {
		const raw = await invokeSafe("cluster_stats", { trust: null });
		return validateClusterStats("cluster_stats", raw).reclaimable_bytes;
	}
	async bulkDeleteFiles(requests, mode) {
		const raw = await invokeSafe("bulk_delete_files", {
			groupRequests: requests.map((request) => ({
				group_id: request.groupId,
				file_ids: [...request.fileIds],
				confirm_best: request.confirmBest ?? false
			})),
			mode
		});
		return validateDeleteResultArray("bulk_delete_files", raw).map(toDeleteOutcome);
	}
	async progress() {
		const raw = await invokeSafe("daemon_progress");
		const wire = validateProgressSnapshot("daemon_progress", raw);
		return {
			pending: wire.pending,
			running: wire.running,
			done: wire.done,
			failed: wire.failed,
			roots: wire.roots ?? [],
			cpuUsagePermille: wire.cpu_usage_permille ?? 0,
			rssBytes: wire.rss_bytes ?? 0,
			throughputBytesPerSec: wire.throughput_bytes_per_sec ?? 0,
			pendingBytes: wire.pending_bytes ?? 0,
			currentFiles: wire.current_files ?? [],
			partialPending: wire.partial_pending ?? 0,
			partialRunning: wire.partial_running ?? 0,
			partialDone: wire.partial_done ?? 0,
			partialSkipped: wire.partial_skipped ?? {},
			partialFailed: wire.partial_failed ?? 0,
			folderScanning: wire.folder_scanning ?? false,
			scanDiscovered: wire.scan_discovered ?? 0,
			groupsRevision: wire.groups_revision,
			runState: wire.run_state ?? "idle",
			runGeneration: wire.run_generation ?? 0,
			passDone: wire.pass_done ?? 0,
			passTotal: wire.pass_total ?? 0,
			passStartedAt: wire.pass_started_at ?? 0,
			lastPassFinishedAt: wire.last_pass_finished_at ?? 0,
			lastPassProcessed: wire.last_pass_processed ?? 0,
			lastPassFailed: wire.last_pass_failed ?? 0,
			lastPassOutcome: wire.last_pass_outcome ?? "none",
			missingHolds: wire.missing_holds ?? 0,
			precisePending: wire.precise_pending ?? 0,
			preciseDone: wire.precise_done ?? 0,
			preciseFailed: wire.precise_failed ?? 0,
			precisePhase: wire.precise_phase ?? "idle",
			preciseUnavailableReason: wire.precise_unavailable_reason,
			gpuInferenceFallbackReason: wire.gpu_inference_fallback_reason,
			preciseLastPassFinishedAt: wire.precise_last_pass_finished_at ?? 0,
			precisePaused: wire.precise_paused ?? false
		};
	}
	async partialOverlaps(groupIds, signal) {
		const raw = signal ? await invokeSafe("partial_overlaps", { groupIds: [...groupIds] }, { signal }) : await invokeSafe("partial_overlaps", { groupIds: [...groupIds] });
		return validateClipOverlapArray("partial_overlaps", raw).map((o) => ({
			clipFileId: o.clip_file_id,
			sourceFileId: o.source_file_id,
			matchedScenes: o.matched_scenes,
			clipScenes: o.clip_scenes,
			startMs: o.start_ms,
			endMs: o.end_ms,
			clipStartMs: o.clip_start_ms,
			clipEndMs: o.clip_end_ms,
			introOutro: o.intro_outro
		}));
	}
	async failedTasks(limit) {
		const raw = await invokeSafe("failed_tasks", { limit });
		return validateFailedTaskArray("failed_tasks", raw).map((t) => ({
			taskId: t.task_id,
			path: t.path,
			reason: t.reason,
			attempts: t.attempts
		}));
	}
	async crossGroupConflicts(groupIds) {
		if (groupIds.length === 0) return [];
		const raw = await invokeSafe("cross_group_conflicts", { groupIds: [...groupIds] });
		return validateCrossGroupConflictArray("cross_group_conflicts", raw).map(toCrossGroupConflict);
	}
	async operationArtifacts() {
		const raw = await invokeSafe("operation_artifact_list");
		return validateOperationArtifactArray("operation_artifact_list", raw).map(toOperationArtifact);
	}
	async previewOperationArtifactCleanup(artifactIds) {
		const raw = await invokeSafe("operation_artifact_preview", { artifact_ids: [...artifactIds] });
		const p = validateOperationArtifactPreview("operation_artifact_preview", raw);
		return {
			previewToken: p.preview_token,
			expiresAtUnixMs: p.expires_at_unix_ms,
			totalBytes: p.total_bytes,
			artifacts: p.artifacts.map(toOperationArtifact)
		};
	}
	async cleanupOperationArtifacts(previewToken) {
		const raw = await invokeSafe("operation_artifact_cleanup", {
			preview_token: previewToken,
			confirmed: true
		});
		const r = validateOperationArtifactCleanupResult("operation_artifact_cleanup", raw);
		return {
			attemptId: r.attempt_id,
			status: r.status,
			entries: r.entries.map((e) => ({
				artifactId: e.artifact_id,
				deletedFiles: e.deleted_files,
				remainingFiles: e.remaining_files,
				errorCode: e.error_code
			}))
		};
	}
	async undoLastDelete(expectedBatchId) {
		const raw = expectedBatchId === void 0 ? await invokeSafe("undo_last_delete") : await invokeSafe("undo_last_delete", { batchId: expectedBatchId });
		return toUndoOutcome(validateUndoResult("undo_last_delete", raw));
	}
	async undoDeleteBatches(batchIds) {
		const raw = await invokeSafe("undo_delete_batches", { batchIds: [...batchIds] });
		return validateUndoResultArray("undo_delete_batches", raw).map(toUndoOutcome);
	}
};
function toUndoOutcome(result) {
	return {
		ok: result.ok,
		groupId: result.group_id,
		restoredFileIds: result.restored_file_ids,
		missingPaths: result.missing_paths,
		detail: undoMessage(result.code, result.params) ?? result.detail,
		...result.code !== null ? { code: result.code } : {},
		...result.params && Object.keys(result.params).length > 0 ? { params: result.params } : {}
	};
}
function undoMessage(code, params) {
	if (!code) return null;
	return translateCode("undo_messages", code.replace(/^undo_/i, ""), params) ?? null;
}
function restoreRefusalMessage(code, params) {
	if (!code) return t("backups.refusal_unknown");
	const normalized = code.toLowerCase();
	const countRaw = params?.count;
	const hasCount = typeof countRaw === "string" && /^\d+$/.test(countRaw);
	if (normalized === "restore.pending_deletes" && !hasCount) return t("backups.refusal_pending_deletes_generic");
	if (normalized === "restore.undoable_deletes" && !hasCount) return t("backups.refusal_undoable_deletes_generic");
	const formattedParams = params && hasCount ? {
		...params,
		count: formatNumber(Number(countRaw))
	} : params ?? void 0;
	return translateServerError(normalized, formattedParams) ?? t("backups.refusal_unknown");
}
function toBackupLibrarySummary(s) {
	return {
		schemaVersion: s.schema_version,
		files: s.files,
		decisions: s.decisions,
		folders: [...s.folders]
	};
}
function toRestorePreview(wire) {
	return {
		name: wire.name,
		backup: toBackupLibrarySummary(wire.backup),
		current: wire.current ? toBackupLibrarySummary(wire.current) : null,
		foldersAdded: [...wire.folders_added],
		foldersRemoved: [...wire.folders_removed],
		needsUpdate: wire.needs_update,
		undoableDeletes: wire.undoable_deletes,
		refusal: wire.refusal ? {
			code: wire.refusal.code,
			params: { ...wire.refusal.params }
		} : null
	};
}
function parseNonNegativeDecimalParam(cmd, field, raw) {
	if (typeof raw !== "string" || !/^\d+$/.test(raw)) throw new IpcValidationError(cmd, field, raw);
	const n = Number(raw);
	if (!Number.isSafeInteger(n) || n < 0) throw new IpcValidationError(cmd, field, raw);
	return n;
}
function toOperationArtifact(a) {
	return {
		artifactId: a.artifact_id,
		operationId: a.operation_id,
		kind: a.kind,
		sizeBytes: a.size_bytes,
		cleanupAllowed: a.cleanup_allowed,
		blockedReason: a.blocked_reason
	};
}
// src/lib/app-data.ts
var dataSource = new RpcDataSource();
function delayedFlag(source, showDelayMs = 200, minVisibleMs = 300) {
	let shown = false;
	return { get current() {
		return shown;
	} };
}
// src/lib/components/ModalDialog.svelte
function ModalDialog($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		let { open = false, busy = false, titleId, descId, role, keepMounted = false, unstyled = false, class: className = "", testId, onclose: onCloseCallback, onkeydown, children } = $$props;
		$$renderer.push(`<dialog${attr_class(clsx(unstyled ? className : `dlg__content ${className}`.trim()))}${attr("data-testid", testId)}${attr("role", role)}${attr("aria-labelledby", titleId)}${attr("aria-describedby", descId)} aria-modal="true"${attr("closedby", busy ? "none" : "any")}>`);
		if (open || keepMounted) {
			$$renderer.push("<!--[0-->");
			children($$renderer);
			$$renderer.push(`<!---->`);
		} else $$renderer.push("<!--[-1-->");
		$$renderer.push(`<!--]--></dialog>`);
		bind_props($$props, { open });
	});
}
// src/lib/components/Icon.svelte
function Icon($$renderer, $$props) {
	let { name, class: cls = "" } = $$props;
	$$renderer.push(`<svg${attr_class(clsx(cls))} viewBox="0 0 24 24" width="1em" height="1em" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">`);
	if (name === "close") $$renderer.push(`<!--[0--><path d="m6 6 12 12M18 6 6 18"></path>`);
	else if (name === "chevron-left") $$renderer.push(`<!--[1--><path d="m15 5-7 7 7 7"></path>`);
	else if (name === "chevron-right") $$renderer.push(`<!--[2--><path d="m9 5 7 7-7 7"></path>`);
	else if (name === "double-left") $$renderer.push(`<!--[3--><path d="m11 6-6 6 6 6m8-12-6 6 6 6"></path>`);
	else if (name === "double-right") $$renderer.push(`<!--[4--><path d="m5 6 6 6-6 6m8-12 6 6-6 6"></path>`);
	else if (name === "review") $$renderer.push(`<!--[5--><path d="M12 2 2 7l10 5 10-5-10-5Z"></path><path d="m2 17 10 5 10-5"></path><path d="m2 12 10 5 10-5"></path>`);
	else if (name === "options") $$renderer.push(`<!--[6--><path d="M4 21v-7M4 10V3M12 21v-9M12 8V3M20 21v-5M20 12V3M1 14h6M9 8h6M17 16h6"></path>`);
	else if (name === "all") $$renderer.push(`<!--[7--><path d="M3 3h7v7H3zM14 3h7v7h-7zM14 14h7v7h-7zM3 14h7v7H3z"></path>`);
	else if (name === "exact") $$renderer.push(`<!--[8--><path d="M5 9h14M5 15h14"></path>`);
	else if (name === "reencode") $$renderer.push(`<!--[9--><path d="M21 2v6h-6M3 12a9 9 0 0 1 15-6.7L21 8M3 22v-6h6M21 12a9 9 0 0 1-15 6.7L3 16"></path>`);
	else if (name === "possible") $$renderer.push(`<!--[10--><circle cx="12" cy="12" r="10"></circle><path d="M9.09 9a3 3 0 0 1 5.83 1c0 2-3 3-3 3"></path><path d="M12 17h.01"></path>`);
	else if (name === "folder") $$renderer.push(`<!--[11--><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"></path>`);
	else if (name === "trash") $$renderer.push(`<!--[12--><path d="M3 6h18M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2m3 0-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6"></path>`);
	else if (name === "pending") $$renderer.push(`<!--[13--><circle cx="12" cy="12" r="9"></circle><path d="M12 7v5l3 2"></path>`);
	else if (name === "running") $$renderer.push(`<!--[14--><path d="M22 12h-4l-3 9L9 3l-3 9H2"></path>`);
	else if (name === "done") $$renderer.push(`<!--[15--><path d="M20 6 9 17l-5-5"></path>`);
	else if (name === "failed") $$renderer.push(`<!--[16--><path d="M10.29 3.86 1.82 18a2 2 0 0 0 1.71 3h16.94a2 2 0 0 0 1.71-3L13.71 3.86a2 2 0 0 0-3.42 0z"></path><path d="M12 9v4M12 17h.01"></path>`);
	else if (name === "power") $$renderer.push(`<!--[17--><path d="M18.36 6.64a9 9 0 1 1-12.73 0M12 2v10"></path>`);
	else if (name === "home") $$renderer.push(`<!--[18--><path d="m3 9 9-7 9 7v11a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"></path><polyline points="9 22 9 12 15 12 15 22"></polyline>`);
	else if (name === "arrow-up") $$renderer.push(`<!--[19--><line x1="12" y1="19" x2="12" y2="5"></line><polyline points="5 12 12 5 19 12"></polyline>`);
	else if (name === "copy") $$renderer.push(`<!--[20--><rect x="9" y="9" width="13" height="13" rx="2" ry="2"></rect><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"></path>`);
	else if (name === "lock") $$renderer.push(`<!--[21--><rect x="3" y="11" width="18" height="11" rx="2" ry="2"></rect><path d="M7 11V7a5 5 0 0 1 10 0v4"></path>`);
	else if (name === "search") $$renderer.push(`<!--[22--><circle cx="11" cy="11" r="7"></circle><path d="m20 20-3.5-3.5"></path>`);
	else if (name === "play") $$renderer.push(`<!--[23--><polygon points="6 4 20 12 6 20 6 4"></polygon>`);
	else if (name === "pause") $$renderer.push(`<!--[24--><line x1="8" y1="5" x2="8" y2="19"></line><line x1="16" y1="5" x2="16" y2="19"></line>`);
	else if (name === "sliders") $$renderer.push(`<!--[25--><line x1="4" y1="6" x2="20" y2="6"></line><line x1="4" y1="12" x2="20" y2="12"></line><line x1="4" y1="18" x2="20" y2="18"></line><circle cx="9" cy="6" r="2"></circle><circle cx="15" cy="12" r="2"></circle><circle cx="11" cy="18" r="2"></circle>`);
	else if (name === "film") $$renderer.push(`<!--[26--><rect x="3" y="5" width="18" height="14" rx="2"></rect><path d="M7 5v14M17 5v14M3 9.5h4M17 9.5h4M3 14.5h4M17 14.5h4"></path>`);
	else $$renderer.push("<!--[-1-->");
	$$renderer.push(`<!--]--></svg>`);
}
// src/lib/errors/logCode.ts
function errorCode(err) {
	if (err instanceof IpcValidationError) return `ipc:${err.command}.${err.field}`;
	if (err instanceof BootstrapError) return `http:${err.status}${err.code ? `:${err.code}` : ""}`;
	if (err instanceof Error) {
		const code = err.code;
		return typeof code === "string" ? code : err.name;
	}
	return typeof err;
}
function warnCode(event, err) {
	console.warn(`${event}: ${errorCode(err)}`);
}
// src/lib/model/progress.ts
function totalTasks(s) {
	return s.pending + s.running + s.done + s.failed;
}
function completedFraction(s) {
	const total = totalTasks(s);
	return total === 0 ? 0 : (s.done + s.failed) / total;
}
function isPassOpen(s) {
	return (s.passStartedAt ?? 0) > 0;
}
function dashboardPercent(s, busy) {
	if (isPassOpen(s)) {
		const total = s.passTotal ?? 0;
		return total === 0 ? 0 : Math.min(99, Math.floor((s.passDone ?? 0) / total * 100));
	}
	return Math.min(busy ? 99 : 100, Math.round(completedFraction(s) * 100));
}
function lastPassLabel(s) {
	const finished = s.lastPassFinishedAt ?? 0;
	if (finished <= 0) return null;
	const at = /* @__PURE__ */ new Date(finished * 1e3);
	const hhmm = formatTime(at, { hour12: false });
	const processed = s.lastPassProcessed ?? 0;
	const failed = s.lastPassFailed ?? 0;
	const counts = [processed > 0 ? t("progress_model.processed_count", { count: formatNumber(processed) }) : null, failed > 0 ? t("progress_model.failed_count", { count: formatNumber(failed) }) : null].filter((part) => part !== null);
	switch (s.lastPassOutcome) {
		case "failed": return [t("progress_model.pass_finished_failed", { time: hhmm }), ...counts].join(" · ");
		case "cancelled": return [t("progress_model.pass_finished_cancelled", { time: hhmm }), ...counts].join(" · ");
		default: return `${t("progress_model.pass_finished_default", { time: hhmm })} · ${counts.length > 0 ? counts.join(" · ") : t("progress_model.pass_no_changes")}`;
	}
}
function isScanning(s) {
	return s.pending + s.running > 0;
}
function isFolderScanning(s) {
	return s.folderScanning ?? false;
}
function partialOutstanding(s) {
	return (s.partialPending ?? 0) + (s.partialRunning ?? 0);
}
var PARTIAL_SKIP_REASON_KEYS = {
	"unsupported-codec": "progress_model.skip_unsupported_codec",
	"decode-failed": "progress_model.skip_decode_failed",
	"duration-cap": "progress_model.skip_duration_cap",
	unprobeable: "progress_model.skip_unprobeable",
	"no-scenes": "progress_model.skip_no_scenes",
	"exact-full-dup": "progress_model.skip_exact_full_dup",
	"retry-exhausted": "progress_model.skip_retry_exhausted"
};
var PARTIAL_SKIP_REASON_LABELS = new Proxy({}, { get(_target, prop) {
	const key = PARTIAL_SKIP_REASON_KEYS[prop];
	return key ? t(key) : void 0;
} });
function partialSkippedTotal(s) {
	const m = s.partialSkipped;
	if (!m) return 0;
	let total = 0;
	for (const n of Object.values(m)) total += n;
	return total;
}
function partialSkippedBreakdown(s) {
	const m = s.partialSkipped;
	if (!m) return "";
	return Object.entries(m).filter(([, n]) => n > 0).sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0])).map(([reason, n]) => `${PARTIAL_SKIP_REASON_LABELS[reason] ?? reason} ${n}`).join(", ");
}
function partialFailedTotal(s) {
	return s.partialFailed ?? 0;
}
function remaining(s) {
	return s.pending + s.running;
}
function drainRateSeries(samples, window = 8) {
	const sampleWindow = Math.max(1, Math.floor(window));
	const series = [];
	for (let i = 1; i < samples.length; i += 1) {
		const start = Math.max(0, i - sampleWindow);
		const dt = (samples[i].timestampMs - samples[start].timestampMs) / 1e3;
		const drained = (samples[start].snapshot.pendingBytes ?? 0) - (samples[i].snapshot.pendingBytes ?? 0);
		series.push(dt > 0 && drained > 0 ? drained / dt : 0);
	}
	return series;
}
var ETA_DISPLAY_ALPHA = .15;
var EtaEstimator = class {
	ewmaRate = null;
	prevTimestampMs = null;
	prevPendingBytes = null;
	latestPendingBytes = 0;
	displayValue = null;
	nullHolds = 0;
	push(sample, opts) {
		const t = sample.timestampMs;
		const pending = sample.snapshot.pendingBytes ?? 0;
		const rem = remaining(sample.snapshot);
		const dt = this.prevTimestampMs === null ? 0 : Math.max(0, (t - this.prevTimestampMs) / 1e3);
		if (opts?.paused) {
			this.prevTimestampMs = t;
			this.prevPendingBytes = pending;
			this.latestPendingBytes = pending;
			return;
		}
		if (this.prevTimestampMs !== null && dt > 0 && this.prevPendingBytes !== null) {
			const drained = Math.max(0, this.prevPendingBytes - pending);
			const instRate = drained / dt;
			if (this.ewmaRate === null) {
				if (drained > 0) this.ewmaRate = instRate;
			} else {
				const alpha = 1 - Math.exp(-dt / 120);
				this.ewmaRate += alpha * (instRate - this.ewmaRate);
			}
		}
		this.prevTimestampMs = t;
		this.prevPendingBytes = pending;
		this.latestPendingBytes = pending;
		const raw = this.rawEta();
		if (rem <= 0) {
			this.displayValue = null;
			this.nullHolds = 0;
			return;
		}
		if (raw === null) {
			if (this.displayValue !== null && this.nullHolds < 8) {
				this.nullHolds += 1;
				this.displayValue = Math.max(0, this.displayValue - dt);
			} else {
				this.displayValue = null;
				this.nullHolds = 0;
			}
			return;
		}
		this.nullHolds = 0;
		if (this.displayValue === null) this.displayValue = raw;
		else {
			const expected = this.displayValue - dt;
			this.displayValue = Math.max(0, expected + ETA_DISPLAY_ALPHA * (raw - expected));
		}
	}
	rate() {
		return this.ewmaRate;
	}
	rawEta() {
		if (this.latestPendingBytes <= 0) return null;
		if (this.ewmaRate === null || this.ewmaRate <= 0) return null;
		return this.latestPendingBytes / this.ewmaRate;
	}
	displayEta() {
		return this.displayValue === null ? null : Math.round(this.displayValue);
	}
	reset() {
		this.ewmaRate = null;
		this.prevTimestampMs = null;
		this.prevPendingBytes = null;
		this.latestPendingBytes = 0;
		this.displayValue = null;
		this.nullHolds = 0;
	}
};
function round2(n) {
	return Math.round(n * 100) / 100;
}
function sparklinePath(values, width, height) {
	if (values.length === 0) return "";
	const mid = round2(height / 2);
	if (values.length === 1) return `M 0,${mid} L ${round2(width)},${mid}`;
	let min = values[0];
	let max = values[0];
	for (const v of values) {
		if (v < min) min = v;
		if (v > max) max = v;
	}
	const span = max - min;
	const lastIndex = values.length - 1;
	const points = values.map((v, i) => {
		return `${round2(i / lastIndex * width)},${span === 0 ? mid : round2(height - (v - min) / span * height)}`;
	});
	return `M ${points[0]} ${points.slice(1).map((p) => `L ${p}`).join(" ")}`;
}
var ProgressHistory = class {
	capacity;
	buffer = [];
	constructor(capacity = 121) {
		this.capacity = Math.max(1, Math.floor(capacity));
	}
	push(sample) {
		this.buffer.push(sample);
		if (this.buffer.length > this.capacity) this.buffer.splice(0, this.buffer.length - this.capacity);
	}
	samples() {
		return [...this.buffer];
	}
	bytesThroughput() {
		return drainRateSeries(this.buffer);
	}
};
var IDLE_POLL_MS = 5e3;
function pollIntervalMs(scanning) {
	return scanning ? 800 : IDLE_POLL_MS;
}
var ERROR_BACKOFF_MAX_MS = 3e4;
var ERROR_BACKOFF_BASE_MS = 2e3;
function errorBackoffMs(consecutiveErrors) {
	if (consecutiveErrors <= 0) return ERROR_BACKOFF_BASE_MS;
	return Math.min(ERROR_BACKOFF_BASE_MS * 2 ** (consecutiveErrors - 1), ERROR_BACKOFF_MAX_MS);
}
function refreshLimit(pageSize, currentLength) {
	return Math.max(pageSize, currentLength);
}
async function fetchPrefix(count, maxLimit, fetchPage) {
	let out = [];
	for (let offset = 0; offset < count; offset += maxLimit) {
		const page = await fetchPage(offset, Math.min(maxLimit, count - offset));
		if (page.length === 0) break;
		out = offset === 0 ? page : out.concat(page);
	}
	return out;
}
function canSkipGroupRefresh(currentRevision, lastRevision) {
	return currentRevision !== null && lastRevision !== null && currentRevision === lastRevision;
}
function shouldRefreshGroups(prevTotal, newTotal, scanning, hasSelection, revisionChanged = false) {
	if (hasSelection) return false;
	return revisionChanged || newTotal !== prevTotal || scanning;
}
function formatRelativeActivity(lastActivityMs, nowMs) {
	if (lastActivityMs === null) return null;
	const deltaSec = Math.max(0, Math.floor((nowMs - lastActivityMs) / 1e3));
	if (deltaSec < 5) return t("progress_model.activity_just_now");
	if (deltaSec < 60) return t("progress_model.activity_seconds_ago", { count: deltaSec });
	if (deltaSec < 3600) return t("progress_model.activity_minutes_ago", { count: Math.floor(deltaSec / 60) });
	if (deltaSec < 86400) return t("progress_model.activity_hours_ago", { count: Math.floor(deltaSec / 3600) });
	return t("progress_model.activity_days_ago", { count: Math.floor(deltaSec / 86400) });
}
export { cancelPendingAuthWaits as A, runCommand as B, Icon as C, restoreRefusalMessage as D, dataSource as E, onAuthRequired as F, statusLabel as H, onAuthRestored as I, pingDaemon as L, forceRescanPaths as M, invokeSafe as N, BootstrapError as O, listDirectories as P, registerWebFolderPicker as R, warnCode as S, delayedFlag as T, rejectMessage as U, statusClass as V, warnMessage as W, refreshLimit as _, errorBackoffMs as a, sparklinePath as b, isFolderScanning as c, lastPassLabel as d, partialFailedTotal as f, pollIntervalMs as g, partialSkippedTotal as h, dashboardPercent as i, forceRescanDirectory as j, bootstrapRequest as k, isPassOpen as l, partialSkippedBreakdown as m, ProgressHistory as n, fetchPrefix as o, partialOutstanding as p, canSkipGroupRefresh as r, formatRelativeActivity as s, EtaEstimator as t, isScanning as u, remaining as v, ModalDialog as w, totalTasks as x, shouldRefreshGroups as y, rescanDirectory as z };

//# sourceMappingURL=progress.js.map