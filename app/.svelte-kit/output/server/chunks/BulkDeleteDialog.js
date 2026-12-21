import { a as ensure_array_like, f as attr, g as escape_html, i as derived, r as bind_props, s as props_id, t as attr_class } from "./server2.js";
import { t as ModalDialog } from "./ModalDialog.js";
import { t as DeleteModeSelect } from "./DeleteModeSelect.js";
import { n as BEST_COPY_MODE_OPTIONS } from "./settingsStore.svelte.js";
import { _ as formatBytes, m as fileName, o as t, r as formatNumber } from "./i18n.js";
import { c as deleteModeConfirmLabel, u as needsModeAcknowledgement } from "./safe-delete.js";
// src/lib/components/BulkDeleteDialog.svelte
function BulkDeleteDialog($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		const uid = props_id($$renderer);
		let { open = false, plan, mode = void 0, policy, defaultPolicy, recomputing = false, busy = false, conflicts = [], notice = "", progress = null, onpolicychange, onconfirm } = $$props;
		const titleId = `${uid}-title`;
		const descId = `${uid}-desc`;
		const policySelectId = `${uid}-policy`;
		let acknowledged = false;
		let excludeConflicts = false;
		let manualExcludedIds = /* @__PURE__ */ new Set();
		const defaultPolicyLabel = derived(() => {
			if (!defaultPolicy) return "";
			const opt = BEST_COPY_MODE_OPTIONS.find((o) => o.value === defaultPolicy);
			return opt ? t(opt.labelKey) : defaultPolicy;
		});
		const confirmLabel = derived(() => deleteModeConfirmLabel(mode));
		const allDeleteFileIds = derived(() => new Set(plan.toDelete.map((item) => item.fileId)));
		const allDeleteConflicts = derived(() => conflicts.filter((conflict) => allDeleteFileIds().has(conflict.fileId)));
		const conflictFileIds = derived(() => new Set(allDeleteConflicts().map((c) => c.fileId)));
		const conflictingClusterIds = derived(() => {
			const ids = /* @__PURE__ */ new Set();
			if (conflictFileIds().size === 0) return ids;
			for (const entry of plan.perCluster) for (const fid of entry.selected) if (conflictFileIds().has(fid)) {
				ids.add(entry.cluster.clusterId);
				break;
			}
			return ids;
		});
		const planClusterIdSet = derived(() => new Set(plan.perCluster.map((entry) => entry.cluster.clusterId)));
		const activeManualExcludedIds = derived(() => {
			if (manualExcludedIds.size === 0) return /* @__PURE__ */ new Set();
			const ids = /* @__PURE__ */ new Set();
			for (const id of manualExcludedIds) if (planClusterIdSet().has(id)) ids.add(id);
			return ids;
		});
		const allExcludedClusterIds = derived(() => {
			return new Set(activeManualExcludedIds());
		});
		const previewClusters = derived(() => plan.perCluster);
		const effectivePerCluster = derived(() => allExcludedClusterIds().size > 0 ? plan.perCluster.filter((entry) => !allExcludedClusterIds().has(entry.cluster.clusterId)) : plan.perCluster);
		const effectiveCounts = derived(() => {
			if (allExcludedClusterIds().size === 0) return {
				toDeleteCount: plan.toDelete.length,
				keptCount: plan.kept.length,
				reclaimedBytes: plan.reclaimedBytes
			};
			const delById = /* @__PURE__ */ new Map();
			const keptById = /* @__PURE__ */ new Map();
			const planDelLookup = new Map(plan.toDelete.map((f) => [f.fileId, f]));
			for (const entry of effectivePerCluster()) {
				const members = entry.cluster.members;
				if (Array.isArray(members)) {
					for (const m of members) if (entry.selected.has(m.fileId)) {
						if (!delById.has(m.fileId)) delById.set(m.fileId, m);
					} else if (!keptById.has(m.fileId)) keptById.set(m.fileId, m);
				} else for (const fid of entry.selected) {
					const hit = planDelLookup.get(fid);
					if (hit && !delById.has(fid)) delById.set(fid, hit);
				}
			}
			let reclaimedBytes = 0;
			for (const f of delById.values()) reclaimedBytes += f.sizeBytes;
			return {
				toDeleteCount: delById.size,
				keptCount: keptById.size,
				reclaimedBytes
			};
		});
		const canProceed = derived(() => effectivePerCluster().length > 0);
		const effectiveDeleteFileIds = derived(() => {
			if (allExcludedClusterIds().size === 0) return allDeleteFileIds();
			const ids = /* @__PURE__ */ new Set();
			for (const entry of effectivePerCluster()) for (const fid of entry.selected) ids.add(fid);
			return ids;
		});
		const deleteConflicts = derived(() => allDeleteConflicts().filter((conflict) => effectiveDeleteFileIds().has(conflict.fileId)));
		const requiresAck = derived(() => canProceed() && (needsModeAcknowledgement(mode) || deleteConflicts().length > 0));
		const confirmDisabled = derived(() => busy || recomputing || !canProceed() || requiresAck() && true);
		derived(() => {
			return [];
		});
		let $$settled = true;
		let $$inner_renderer;
		function $$render_inner($$renderer) {
			ModalDialog($$renderer, {
				busy,
				titleId,
				descId,
				get open() {
					return open;
				},
				set open($$value) {
					open = $$value;
					$$settled = false;
				},
				children: ($$renderer) => {
					$$renderer.push(`<h2${attr("id", titleId)} class="dlg__title">${escape_html(t("bulk_dialog.title_confirm", { label: confirmLabel() }))}</h2> <p${attr("id", descId)} class="dlg__desc">`);
					if (canProceed()) $$renderer.push(`<!--[0-->${escape_html(t("bulk_dialog.desc_proceed", {
						toDelete: formatNumber(effectiveCounts().toDeleteCount),
						kept: formatNumber(effectiveCounts().keptCount)
					}))}`);
					else $$renderer.push(`<!--[-1-->${escape_html(t("bulk_dialog.desc_empty"))}`);
					$$renderer.push(`<!--]--></p> <div class="dlg__controls-row svelte-afvvu1">`);
					DeleteModeSelect($$renderer, {
						busy,
						testId: "bulk-delete-mode",
						get mode() {
							return mode;
						},
						set mode($$value) {
							mode = $$value;
							$$settled = false;
						}
					});
					$$renderer.push(`<!----> `);
					if (policy && onpolicychange) {
						$$renderer.push(`<!--[0--><label class="dlg__field"${attr("for", policySelectId)}><span>${escape_html(t("bulk_dialog.policy_label"))}</span> `);
						$$renderer.select({
							id: policySelectId,
							class: "input",
							"data-testid": "bulk-policy-select",
							value: policy,
							disabled: busy || recomputing,
							onchange: (e) => onpolicychange(e.currentTarget.value)
						}, ($$renderer) => {
							$$renderer.push(`<!--[-->`);
							const each_array = ensure_array_like(BEST_COPY_MODE_OPTIONS);
							for (let $$index = 0, $$length = each_array.length; $$index < $$length; $$index++) {
								let opt = each_array[$$index];
								$$renderer.option({ value: opt.value }, ($$renderer) => {
									$$renderer.push(`${escape_html(t(opt.labelKey))}`);
								});
							}
							$$renderer.push(`<!--]-->`);
						});
						$$renderer.push(`</label>`);
					} else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--></div> `);
					if (policy && defaultPolicy && policy !== defaultPolicy) $$renderer.push(`<!--[0--><p class="dlg__policy-hint svelte-afvvu1" data-testid="bulk-policy-custom-hint">${escape_html(t("bulk_dialog.policy_custom_hint", { defaultLabel: defaultPolicyLabel() }))}</p>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> `);
					if (recomputing) $$renderer.push(`<!--[0--><p class="dlg__progress svelte-afvvu1" role="status" aria-live="polite">${escape_html(t("bulk_dialog.policy_recomputing"))}</p>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> `);
					if (previewClusters().length > 0) {
						$$renderer.push(`<!--[0--><div class="dlg__reclaim svelte-afvvu1"><span>${escape_html(t("bulk_dialog.reclaim_only"))} <strong class="dlg__reclaim-val num-unit svelte-afvvu1">${escape_html(formatBytes(effectiveCounts().reclaimedBytes))}</strong></span> <div class="dlg__reclaim-actions svelte-afvvu1">`);
						if (activeManualExcludedIds().size > 0) $$renderer.push(`<!--[0--><span class="dlg__manual-note svelte-afvvu1" data-testid="bulk-manual-excluded-note">${escape_html(t("bulk_dialog.queue_manual_excluded_note", { count: formatNumber(activeManualExcludedIds().size) }))}</span> <button type="button" class="btn btn--ghost dlg__toggle-btn svelte-afvvu1"${attr("disabled", busy, true)}>${escape_html(t("bulk_dialog.queue_restore_all"))}</button>`);
						else $$renderer.push("<!--[-1-->");
						$$renderer.push(`<!--]--> <button type="button" class="btn btn--ghost dlg__toggle-btn svelte-afvvu1">${escape_html(t("bulk_dialog.toggle_details_expand"))}</button></div></div> `);
						$$renderer.push("<!--[-1-->");
						$$renderer.push(`<!--]-->`);
					} else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> `);
					if (notice) $$renderer.push(`<!--[0--><p class="dlg__issue dlg__issue--warn" role="alert" data-testid="bulk-plan-changed-notice">${escape_html(notice)}</p>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> `);
					if (plan.skippedClusterIds.length > 0) $$renderer.push(`<!--[0--><p class="dlg__issue dlg__issue--warn">${escape_html(t("bulk_dialog.skipped_clusters_warn", { count: formatNumber(plan.skippedClusterIds.length) }))}</p>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> `);
					if (allDeleteConflicts().length > 0) {
						$$renderer.push(`<!--[0--><div class="dlg__issue dlg__issue--warn" data-testid="bulk-cross-group-conflicts"><div class="dlg__conflict-head svelte-afvvu1"><span>`);
						$$renderer.push(`<!--[-1-->${escape_html(t("bulk_dialog.conflict_warn", { count: formatNumber(allDeleteConflicts().length) }))}`);
						$$renderer.push(`<!--]--></span> `);
						if (conflictingClusterIds().size > 0) $$renderer.push(`<!--[0--><button type="button" class="btn btn--outline dlg__exclude-btn svelte-afvvu1"${attr("aria-pressed", excludeConflicts)}${attr("disabled", busy, true)} data-testid="bulk-exclude-conflicts">${escape_html(t("bulk_dialog.exclude_conflicts_btn", { count: formatNumber(conflictingClusterIds().size) }))}</button>`);
						else $$renderer.push("<!--[-1-->");
						$$renderer.push(`<!--]--></div> `);
						{
							$$renderer.push(`<!--[0--><ul><!--[-->`);
							const each_array_4 = ensure_array_like(allDeleteConflicts());
							for (let $$index_4 = 0, $$length = each_array_4.length; $$index_4 < $$length; $$index_4++) {
								let conflict = each_array_4[$$index_4];
								$$renderer.push(`<li translate="no">${escape_html(t("bulk_dialog.conflict_item", {
									name: fileName(conflict.path),
									groups: conflict.memberships.filter((m) => m.isBest).map((m) => m.groupId).join(", #")
								}))}</li>`);
							}
							$$renderer.push(`<!--]--></ul>`);
						}
						$$renderer.push(`<!--]--></div>`);
					} else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> `);
					if (mode === "permanent") $$renderer.push(`<!--[0--><p class="dlg__issue dlg__issue--error">${escape_html(t("delete_messages.permanent"))}</p>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> `);
					if (requiresAck()) {
						$$renderer.push(`<!--[0--><label class="dlg__ack"><input type="checkbox"${attr("checked", acknowledged, true)}/> `);
						if (deleteConflicts().length > 0 && mode === "permanent") $$renderer.push(`<!--[0-->${escape_html(t("bulk_dialog.ack_both"))}`);
						else if (deleteConflicts().length > 0) $$renderer.push(`<!--[1-->${escape_html(t("bulk_dialog.ack_conflict"))}`);
						else $$renderer.push(`<!--[-1-->${escape_html(t("bulk_dialog.ack_danger"))}`);
						$$renderer.push(`<!--]--></label>`);
					} else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> `);
					if (busy && progress) $$renderer.push(`<!--[0--><p class="dlg__progress svelte-afvvu1" role="status" aria-live="polite" data-testid="bulk-delete-progress">${escape_html(t("bulk_dialog.progress", {
						done: formatNumber(progress.done),
						total: formatNumber(progress.total)
					}))}</p>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> <div class="dlg__actions"><button type="button" class="btn btn--outline" data-initial-focus=""${attr("disabled", busy, true)}>${escape_html(t("common.cancel"))}</button> <button type="button"${attr_class(`btn ${mode === "permanent" ? "btn--danger" : "btn--primary"}`)}${attr("disabled", confirmDisabled(), true)}${attr("aria-busy", busy || recomputing)}>${escape_html(t("bulk_dialog.btn_confirm_groups", {
						label: confirmLabel(),
						count: formatNumber(effectivePerCluster().length)
					}))}</button></div>`);
				},
				$$slots: { default: true }
			});
		}
		do {
			$$settled = true;
			$$inner_renderer = $$renderer.copy();
			$$render_inner($$inner_renderer);
		} while (!$$settled);
		$$renderer.subsume($$inner_renderer);
		bind_props($$props, {
			open,
			mode
		});
	});
}
export { BulkDeleteDialog as default };

//# sourceMappingURL=BulkDeleteDialog.js.map