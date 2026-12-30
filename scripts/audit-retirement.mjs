// Read source blobs only. No imports from the old checkout and no test execution.
import { execFileSync } from 'node:child_process'
import { readFileSync, writeFileSync } from 'node:fs'
import { gunzipSync } from 'node:zlib'
import { fileURLToPath } from 'node:url'
import ts from 'typescript'

process.chdir(fileURLToPath(new URL('../', import.meta.url)))
const base = 'cf81e39016ca0e762a36c0be4136bafab7432616'
const git = (args, input) => execFileSync('git', args, { input, maxBuffer: 32e6 })
const paths = git(['diff', '--name-only', '--diff-filter=D', base, '6f9cd04', '--',
  'tests/*.test.ts', 'scripts/*.ts']).toString().trim().split('\n')
const blobs = git(['cat-file', '--batch'], paths.map(f => base + ':' + f + '\n').join(''))
const sources = new Map()
let offset = 0
for (const path of paths) {
  const end = blobs.indexOf(10, offset)
  const length = Number(blobs.subarray(offset, end).toString().split(' ')[2])
  if (!length) throw Error(path)
  const text = blobs.subarray(end + 1, end + 1 + length).toString()
  offset = end + 2 + length
  const source = ts.createSourceFile(path, text, ts.ScriptTarget.Latest, true)
  if (source.parseDiagnostics.length) throw Error('Parse failed for ' + path)
  sources.set(path, source)
}

const recorded = new Set(gunzipSync(readFileSync('native/fixtures/parity/contracts.jsonl.gz'))
  .toString().trim().split('\n').map(line => JSON.parse(line)[0]))
const checker = sources.get('scripts/check-vault-library.ts').text
const bindings = new Map()
for (const [, fn, args] of checker.matchAll(/^(?:await )?(verify\w+)\((bindings\.[^)]+)\)/gm)) {
  const names = args.split(',').map(s => s.trim().replace(/^bindings\./, ''))
  if (names.every(n => recorded.has(n))) bindings.set(fn, names.join('+'))
}
function walk(node, visit) {
  visit(node)
  ts.forEachChild(node, child => { walk(child, visit) })
}
// Parameter labels come from static arrays. Do not execute legacy callbacks.
function variants(expression, source) {
  while (ts.isAsExpression(expression)) expression = expression.expression
  const key = expression.getText()
  const labels = name => {
    const found = source.statements.flatMap(s => ts.isVariableStatement(s)
      ? [...s.declarationList.declarations] : []).find(d => d.name.getText() === name)
    return found.initializer.elements.map(e => e.elements[0].text)
  }
  if (key.startsWith('[...keyRevocations')) return ['key','server'].flatMap(n =>
    labels(n + 'Revocations').map(l => n + ' ' + l))
  if (key.startsWith('serverRevocations.filter')) return labels('serverRevocations').filter(l => key.includes("'" + l + "'"))
  if (key.endsWith('Revocations')) return labels(key)
  if (!ts.isArrayLiteralExpression(expression)) throw Error('Unresolved variants ' + key)
  return expression.elements.map(e => {
    const v = ts.isArrayLiteralExpression(e) ? e.elements[0] : e
    return ts.isStringLiteral(v) ? v.text : v.getText()
  })
}
const cases = []
const scripts = []
for (const [file, source] of sources) {
  const script = file.startsWith('scripts/')
  const name = file.replace(/^(tests|scripts)\//, '').replace(/(?:\.test)?\.ts$/, '')
  const line = n => source.getLineAndCharacterOfPosition(n.getStart()).line + 1
  const calls = new Set()
  let assertions = 0
  let tests = 0
  walk(source, node => {
    if (!ts.isCallExpression(node)) return
    const callee = node.expression.getText()
    if (/^(?:expect|assert(?:\.\w+)?)$/.test(callee)) assertions++
    if (bindings.has(callee)) calls.add(callee)
    if (!/^(?:test|it|signupTest)$/.test(callee) && !(ts.isCallExpression(node.expression)
      && /^test\.(?:if|skipIf|each)$/.test(node.expression.expression.getText()))) return
    const [title, body] = node.arguments
    if (!body) throw Error(file + ':' + line(node))
    const checks = new Set()
    let count = 0
    walk(body, n => {
      if (!ts.isCallExpression(n)) return
      const fn = n.expression.getText()
      if (bindings.has(fn)) checks.add(fn)
      if (/^(?:expect|assert(?:\.\w+)?)$/.test(fn)) count++
    })
    let axes = []
    for (let p = node.parent; p; p = p.parent) {
      if (ts.isForOfStatement(p)) axes.unshift(variants(p.expression, source))
    }
    if (callee.startsWith('test.each')) axes.push(variants(node.expression.arguments[0],source))
    const params = axes.reduce((rows, axis) => rows.flatMap(r => axis.map(v => [...r,v])), [[]])
    tests++
    if (!script) {
      for (const row of params) {
        const label = title.text ?? title.getText().slice(1,-1)
        cases.push({ id: name + ':' + line(node), label, params: row.join(' / '),
          count, checks: [...checks], body: body.getText() })
      }
    }
  })
  if (!script && !tests) throw Error('No cases ' + file)
  if (script) {
    for (const m of source.text.matchAll(/export\s+(?:async )?function\s+(verify\w+)/g)) {
      if (bindings.has(m[1])) calls.add(m[1])
    }
    scripts.push({file, tests, assertions, calls: [...calls]})
  }
}
if (scripts.length !== 98 || new Set(cases.map(c => c.id.split(':')[0])).size !== 200) throw Error('Inventory mismatch')

// Keep explicit decisions separate from search results. A search hit can never
// promote an item to covered. Validate named tests against the current tree.
const rust = git(['ls-files', 'native/src/*.rs']).toString().trim().split('\n')
const targets = new Map()
const words = text => new Set(text.replace(/([a-z])([A-Z])/g,'$1 $2').toLowerCase()
  .split(/[^a-z0-9]+/).filter(w => w.length>2 && !/^(?:test|native|tests|the|and|with|for|that|from|are|has|but|can|when|without|does|not|its|let|assert|true|false|new|json|unwrap|use|super|mut|await|async|into|none|some|value|default|expect|const|this|only|return)$/.test(w)))
const freq = new Map()
for (const path of rust) {
  const lines=readFileSync(path,'utf8').replaceAll('\r','').split('\n')
  for (let i=0;i<lines.length;i++) {
    if (!/^\s*#\[(tokio::)?test(?:\(|\])/.test(lines[i])) continue
    let j=i
    while (j<i+10 && j<lines.length && !/\bfn\s+(\w+)/.test(lines[j])) j++
    const fn=lines[j]?.match(/\bfn\s+(\w+)/)?.[1]
    if (!fn || j>=i+10) continue
    const indent=lines[j].match(/^\s*/)[0]
    let end=j+1
    while (end<lines.length && end<j+400 && !lines[end].startsWith(indent+'}')) end++
    const name=words(fn+' '+path.slice(11,-3).split('/').pop())
    const body=words(lines.slice(j,end).join(' '))
    for(const word of body) freq.set(word,(freq.get(word)??0)+1)
    targets.set(path.slice(11)+':'+(j+1),{fn,body,name})
  }
}
function candidate(c) {
  const title=words(c.id+' '+c.label)
  const terms=words(c.body)
  let top=0, hit=''
  for (const [location,t] of targets) {
    let score=0, matches=0
    for(const w of title) if(t.name.has(w)||t.body.has(w)) {
      score+=(t.name.has(w)?2:1)*Math.log(1+targets.size/(1+(freq.get(w)??0)))
      matches++
    }
    if(matches<2) continue
    for(const w of terms) if(t.body.has(w)) score+=0.18*Math.log(1+targets.size/(1+freq.get(w)))
    if(score>top){top=score;hit=location+' '+t.fn}
  }
  return hit
}
const decisions = new Map()
function tested(status,fn,ids) {
  const evidence=[fn].flat().map(name=>{
    const found=[...targets].filter(([,t])=>t.fn===name)
    if (found.length!==1) throw Error('Rust target not unique: '+name)
    return found[0][0]+' '+name
  }).join(' + ')
  for(const id of ids.split(' ')) {
    if(!cases.some(c=>c.id===id)||decisions.has(id)) throw Error('Invalid mapping '+id)
    decisions.set(id,[status,evidence])
  }
}
tested('ported','collect_preserves_line_endings_across_chunks','sse-framing:13')
tested('ported','relay_preserves_protocol_across_line_endings','sse-framing:27')
tested('ported','interleaved_choices_keep_independent_text_and_finish_reasons','sse-framing:33')
tested('ported','current_password_checks_share_login_failures_and_clear_only_on_commit','password-throttle:10 password-throttle:21 password-throttle:30 password-throttle:41')
tested('ported','protect_last_provider_exit_including_legacy_and_paused_pins','direct-off:56')
tested('ported','active_and_last_permanent_exits_cannot_be_disabled','direct-off:28')
tested('ported','mapped_and_native_local_hosts_have_the_same_policy','direct-off:20')
tested('ported',['dashboard_and_planner_agree_on_direct_backup_permission','saved_direct_toggle_and_disabled_mcp_pin_never_leak_to_direct'],'direct-off:36')
tested('ported','global_rotation_honors_latency_scope_and_direct_consent','core:78')
tested('ported','incompatible_selected_and_explicit_exits_never_reach_free_provider','network-regressions:121')
tested('ported','paused_pool_and_paused_pins_stay_out_of_provider_standby','network-regressions:133')
tested('ported','pinned_order_refusal_and_legacy_backup_scope','provider-routes:17')
tested('covered','legacy_aliases_match_exactly_and_invalid_kinds_stay_qualified','model-grant-metadata:86 model-grant-metadata:155')
tested('ported','vault_preserves_grant_scope_when_catalog_ids_disappear_or_collide','model-grant-metadata:28 model-grant-metadata:36 model-grant-metadata:48 model-grant-metadata:136')
tested('ported','whole_list_edits_keep_prior_decisions_and_fail_closed_for_legacy_slashes','model-grant-metadata:59 model-grant-metadata:71 model-grant-metadata:146')
tested('ported','grant_edits_are_atomic_and_client_metadata_is_ignored','model-grant-metadata:96 model-grant-metadata:108 model-grant-metadata:118 model-grant-metadata:127')
tested('ported','matches_legacy_node_password_vector','native-kdf-crypto:17')
tested('ported','seals_opens_strips_admin_and_ephemeral_routes','backup:18')
tested('ported','backup_replaces_routes_preserves_current_password_and_restores_admission_limits','backup:35 backup:101')
tested('ported','performance_weights_tokens_by_time_and_omits_empty_minutes','metrics-route:83')
tested('ported','uptime_uses_observed_minutes_and_separates_provider_failures','metrics-route:100')
tested('ported',['persisted_usage_keeps_zero_days_labels_and_totals_after_log_pruning','usage_windows_labels_and_ties'],'usage:8 usage:20 usage:23')
tested('ported',['settlement_consumes_callback_once_per_independent_attempt','gateway_rollups_commit_once_and_split_attempt_costs_by_model_and_route'],'attempt-usage:4')
tested('ported',['invalid_report_preserves_estimate_and_rounds_fractional_output','refusal_usage_accepts_zero_and_falls_back_per_counter'],'attempt-usage:21')
tested('ported','resumed_choice_invalidates_provisional_token_totals','attempt-usage:34')
// Direct Rust calls cannot inject a malformed JS return array. Validate the output permutation.
tested('ported',['qwen_schedule_is_a_permutation_of_ready_accounts','honors_credit_weight_and_concurrent_load','adapter_contracts'],'provider-schedule:5')
tested('ported','access_checks_expiry_budget_identity_and_dashboard_authority','mcp-access-policy:5')
tested('covered','exact_consent_and_key_grants_intersect','mcp-access-policy:17')
tested('ported',['configuration_cannot_consume_the_first_message','command_inherits_only_public_environment','program_preserves_literal_arguments_and_working_directory'],'mcp-program:4 mcp-program:16')
tested('ported','retirement_is_idempotent_and_preserves_external_clients','retired-workspace:5')
const staleModel = 'failed_refresh_and_delayed_generation_cannot_publish_retired_rows'
const rollbackModels = 'failed_delete_rolls_back_upsert_and_next_commit_survives_reopen'
tested('ported',['model_loopback',staleModel,rollbackModels],'model-writer:19')
tested('ported','model_edits_survive_stale_catalog_and_failed_preference_writes','model-writer:39')
// SQLite batches and the live registry now have separate publication paths.
tested('partial',[rollbackModels,staleModel],'catalog-transaction:6')
const droppedProbe = 'dashboard_disconnect_releases_single_probe_and_preserves_detached_checks'
tested('ported',droppedProbe,'cancel:14 cancel:38')
tested('partial',droppedProbe,'cancel:64')
tested('ported','detached_delivery_times_out_without_cancelling_the_next_call','cancel:54')
decisions.set('gateway-origin-regressions:26',['obsolete','Retired JS Gateway.close() called twice on one handle. Native Gateway has one owning Drop in gateway/mod.rs. HTTP shutdown is a separate operation.'])
tested('partial','catalog_preferences_and_cooldowns_survive_concurrent_provider_refresh','catalog-reconciliation:22')
tested('ported','multi_attempt_rollup_is_atomic_and_rejects_duplicate_debits','activity-transaction:6')
tested('ported','upstream_error_stops_before_success_in_same_or_next_chunk','stream-backpressure:35')
tested('ported',['stalled_upstream_ends_each_client_protocol_and_records_timeout','idle_timeout_closes_each_protocol_with_one_failure'],'stream-timeout-error:25 stream-timeout-error:29 stream-timeout-error:33 stream-timeout-error:37')
tested('ported','silent_reader_is_released_before_timeout_frame_drains','stream-backpressure:104')
// Axum releases the source and settles before handing the error to the consumer.
// No pending write callback remains to destroy on the old one-second timer.
tested('ported',['quota_error_after_paused_output_releases_source_before_drain','silent_reader_is_released_before_timeout_frame_drains'],'stream-backpressure:135')
for(const line of [61,67,160,173,180]) {
  const reason = line < 100 ? 'Synchronous EventEmitter notification inside Sink.write' : 'Bun.serve adapter callbacks and response flags'
  decisions.set('stream-backpressure:'+line,['obsolete',reason+' removed. Axum polls Body on demand and cancels on drop. See pressure_tests.rs.'])
}
tested('covered',['disabled_direct_and_server_pins_never_fall_through','adapter_contracts'],'mcp-native-route:5')
tested('ported',['relay_redirect_messages_strip_sensitive_components','relay_redirect_is_not_followed_and_only_reports_public_destination'],'relay-redirect:13')
tested('ported','relay_redirect_messages_strip_sensitive_components','relay-redirect:24 relay-redirect:30')
tested('ported',['deployment_codes_require_edge_evidence','platform_pages_respect_runtime_evidence_and_expiry'],'relay-platform-off:22 relay-platform-off:34')
tested('ported','relay_platform_outages_rest_only_with_an_eligible_backup','relay-platform-off:72 relay-platform-off:80 core:252')
tested('partial','relay_platform_outages_rest_only_with_an_eligible_backup','relay-platform-off:42')
tested('ported','resting_relay_obeys_provider_restrictions_and_explicit_pins','relay-platform-off:57')
tested('ported','relay_rollups_survive_pruning_and_count_each_exit_once','relay-manage:135')
tested('ported','relay_limit_counts_one_spell_and_does_not_claim_success','relay-manage:147')
tested('partial','relay_targets_are_public_https_domains_only','relay-reach:6')
tested('ported',['renaming_a_masked_route_preserves_login_and_mcp_dependency_without_echoing_secrets','remove_spare_exit_from_pins_but_keep_mcp_route'],'relay-manage:48')
tested('ported',['network_policy_keeps_standby_order_and_large_cursor_precision','unavailable_and_tried_rows_do_not_take_turns'],'network-choice:10')
tested('ported','pasted_lists_preserve_input_order_and_protocol_preference','proxy-engine:27')
tested('ported','imported_proxy_formats_preserve_range_and_json_order','proxy-engine:78')
tested('ported','socks_scheme_and_credentials_define_version_and_dns_mode','proxy-engine:73')
tested('ported','socks4a_domain_and_literal_have_distinct_wire_forms','proxy-engine:102')
tested('ported','credential_delimiters_keep_the_validated_proxy_authority','network-regressions:63')
tested('ported','trace_and_no_content_probes_require_the_expected_response','proxy-engine:118')
tested('ported','kilo_refresh_reconciles_only_successful_catalogs','catalog-reconciliation:43')
tested('ported',['kilo_refresh_reconciles_only_successful_catalogs',staleModel,rollbackModels],'catalog-reconciliation:47')
tested('ported','saved_direct_toggle_and_disabled_mcp_pin_never_leak_to_direct','direct-off:49 direct-off:61')
tested('ported','demand_controls_reads_until_one_terminal_frame','stream-backpressure:48 stream-backpressure:74 stream-backpressure:191')
tested('ported','dropping_paused_or_pending_body_cancels_once','stream-backpressure:86 stream-backpressure:97')
tested('ported','quota_error_after_paused_output_releases_source_before_drain','stream-backpressure:125')
tested('ported','immediate_error_without_payload_stops_reads_and_never_completes','stream-backpressure:117')
tested('covered','relay_does_not_follow_redirect_or_forward_private_headers','core:76')
tested('covered','a_paused_gateway_and_repeated_bad_keys_are_refused','core:772')
tested('ported','public_endpoints_separate_admin_credentials_origin_and_readiness','core:41 core:59 core:74 core:824 core:828')
tested('ported','text_roundtrips_over_all_client_protocols_and_preserves_usage','core:46 core:50 core:51 core:52 core:53 core:54')
tested('ported','protocol_tool_results_retain_original_call_ids','core:55')
tested('ported','unrelated_status_and_retry_after_never_confirm_a_limit','exit-confirmation:23')
tested('ported','missing_failed_and_stalled_probes_are_inconclusive','exit-confirmation:29 exit-confirmation:56')
tested('partial','confirmation_needs_bounded_positive_evidence','exit-confirmation:42 exit-confirmation:46 exit-confirmation:49')
tested('ported','stale_servers_are_hidden_and_calls_stop_during_initialization_or_between_batch_items','mcp-revocation:68 mcp-revocation:76 mcp-revocation:84 mcp-revocation:106 mcp-revocation:114 mcp-revocation:125 mcp-revocation:142 mcp-revocation:156 mcp-revocation:169')
tested('ported','negotiated_session_expires_once_and_builtin_grants_are_rechecked','mcp-revocation:132 mcp-revocation:150 mcp-revocation:179')
tested('ported','invalid_rpc_does_not_dispatch_or_increment_counters','mcp-revocation:205')
tested('ported',['a_valid_key_is_always_required','dashboard_mcp_access_changes_take_effect_without_resetting_server','dashboard_mcp_probe_is_unsaved_and_calls_use_the_saved_entry'],'mcp-revocation:189')
tested('ported','decoded_ceiling_is_inclusive_and_failure_drops_the_source','proxy-safety:203')
tested('ported','interrupted_body_never_returns_prior_records','proxy-safety:238')
tested('ported','gzip_limit_counts_expanded_bytes_and_requires_complete_frames','proxy-safety:229')
tested('ported','split_credentials_survive_while_tls_warnings_omit_login','proxy-safety:220')
tested('ported','explicit_tls_is_never_reinterpreted_as_plaintext','proxy-safety:27')
tested('ported','reject_tls_record_and_descendants_without_dropping_siblings','proxy-safety:54')
tested('ported','arbitrary_metadata_is_scanned_but_credential_fields_are_never_sources','proxy-safety:80')
tested('ported','credentials_round_trip_once_without_changing_the_host','network-regressions:92 network-regressions:107')
tested('ported','downloads_allow_only_canonical_public_ips','network-regressions:51 proxy-engine:96')
tested('ported','source_links_are_deduplicated_and_kept_separate_from_endpoints','proxy-engine:91')
tested('ported','malformed_percent_credentials_fail_before_connect','network-regressions:42')
tested('ported','restored_pool_distinguishes_local_and_remote_dns','proxy-safety:149')
tested('ported','socks4a_domain_and_literal_have_distinct_wire_forms','proxy-safety:165')
tested('ported','socks5_ipv4_mapped_ipv6_retains_all_sixteen_octets','network-regressions:293')
tested('ported','tls_separators_preserve_peers_without_exposing_login_fragments','proxy-safety:101')
tested('ported','unique_aliases_repair_only_missing_matching_fields','toolargs:22 toolargs:25 toolargs:29 toolargs:32 toolargs:35 toolargs:38 toolargs:41')
tested('ported','raw_text_and_optional_tools_keep_bytes','toolargs:45 toolargs:103')
tested('ported','fragmented_args_flush_before_finish_and_at_eof','toolargs:60 toolargs:73 toolargs:99')
tested('ported','parallel_and_inline_calls_keep_indices_order_and_usage','toolargs:77 toolargs:86')
tested('ported','multi_choice_and_unbounded_requests_check_before_dispatch','token-reservation:115')
tested('ported','model_defaults_bound_usage_without_rewriting_completion_limits','token-reservation:127')
tested('ported',['multi_choice_and_unbounded_requests_check_before_dispatch','limited_keys_refuse_unbounded_sessions_and_reserve_default_output'],'token-reservation:160')
tested('ported',['bounds_follow_the_request_and_refuse_what_cannot_be_counted','limited_keys_refuse_unbounded_sessions_and_reserve_default_output'],'token-reservation:170')
tested('ported','rotation_keeps_the_dispatched_hold_and_settles_against_the_same_key_id','token-reservation:64')
tested('ported','concurrent_budget_and_rate_requests_only_bill_actual_usage','token-reservation:51')
tested('covered','current_password_checks_share_login_failures_and_clear_only_on_commit','core:762')
tested('ported','concurrent_logins_respect_failure_capacity_and_address_boundaries','core:780')
tested('ported','trusted_chain_counts_from_the_right_and_defaults_to_peer','core:795')
tested('ported','copied_key_fields_are_not_admission_and_edits_revoke_identical_keys','mcp-revocation:199')
tested('ported','responses_upstream_requires_a_terminal_for_stream_and_collection','protocol-regressions:230')
tested('ported','queued_edits_are_revalidated_before_dispatch_without_double_counting','key-accounting-regressions:133 key-accounting-regressions:155')
tested('ported','waiting_requests_start_in_turn_or_give_up','core:919')
tested('covered','truncated_stream_never_claims_success','protocol-regressions:198')
tested('ported','response_history_keeps_images_roles_and_parallel_call_groups','protocol-regressions:69 protocol-regressions:100')
tested('ported','image_detail_and_one_output_limit_survive_conversion','protocol-regressions:84')
tested('ported','anthropic_content_blocks_stay_contiguous_across_parallel_tools','protocol-regressions:111')
tested('ported','streamed_and_collected_finish_reasons_agree_with_tool_items','protocol-regressions:176')
tested('ported','pinned_exit_explains_cooldown_and_resumes_through_the_saved_route_handler','provider-routes:36')
tested('ported','explicit_pins_do_not_escape_to_global_backups_or_public_pool','provider-routes:25 provider-routes:48 provider-routes:86 provider-routes:93')
tested('ported','spread_preview_and_failure_lookups_never_consume_a_turn','provider-routes:69 provider-routes:78 provider-routes:140')
tested('ported','dashboard_persists_custom_prefix_pins_and_clear_without_silent_fallback','provider-routes:103')
tested('ported','persisted_deletion_preserves_last_paused_pin_and_cleans_spares','provider-routes:118 provider-routes:128')
// These original wrappers also inspect inputs, counters and cleanup. The replay
// assertions live in contract_replay/assertions.rs. Run check-retired-contracts too.
tested('ported','adapter_contracts','freebuff-catalog-cache:7 freebuff-native-probe:71 freebuff-native-session:5 freebuff-native:6 mcp-dispatch:5 mcp-native-batch:5 mcp-native-names:5 mcp-native-route:19 mcp-pending:7 mcp-stream:31 provider-catalog-bridge:7 zai-native-messages:5 zai-native-messages:23 zai-native-request:5 deepai-native-compact:5 deepai-request-bridge:5')
tested('covered','adapter_contracts','freebuff-native-economy:5 mcp-access-policy:28 mcp-builtin-policy:17 mcp-client-control:8 mcp-native-events:5 mcp-native-protocol:5 opencode-native-identity-server:116 provider-messages:6 provider-payload:5 qwenwork-quota:25 workbuddy-balance:17 model-order:5')
tested('ported',['cancelled_stream_debits_partial_text_and_frees_the_unused_hold','cancelled_answers_debit_both_limits_once_per_attempt'],'token-reservation:74')
tested('ported','failed_dispatch_consumes_the_estimate_before_retry_or_chain_fallback','token-reservation:84')
tested('ported','fallback_reserves_its_own_output_default_after_a_paid_refusal','token-reservation:104')
tested('ported','overrun_charges_observed_content_without_forwarding_the_excess','token-reservation:138')
tested('ported','unsafe_provider_usage_cannot_consume_the_whole_key','token-reservation:148')
tested('ported','multiple_choices_keep_the_full_hold_until_the_last_choice_finishes','token-reservation:179')
tested('ported','reduced_output_requires_new_allowance_and_charges_both_dispatches','token-reservation:220 token-reservation:239')
tested('ported','refusal_usage_blocks_the_reduced_retry_before_dispatch','token-reservation:231 token-reservation:256')
tested('ported','unrestricted_retry_is_bounded_and_unrelated_400_is_terminal','token-reservation:328 compatible-refusal:43')
tested('ported','broken_connection_charges_one_estimate_and_releases_capacity','token-reservation:96')
tested('ported','active_edits_release_holds_and_charge_only_surviving_keys','token-reservation:191')
// Each of these fixtures injected a faulty response into a deleted TS-to-DLL
// callback. No RPC, provider or wire response was the source of the bad data.
const retiredCallbacks = {
  'network-choice:22':'JS snapshot redaction and injected invalid route indices. Rust selects indices internally.',
  'dashboard-session:15':'invalid byte count, exception or non-boolean validator',
  'dashboard-throttle:22':'non-integer or negative DesktopGate callback',
  'deepai-request-bridge:13':'substituted model, storage or stream flag from converter',
  'freebuff-catalog-cache:31':'substituted handle or opening time from catalog callback',
  'freebuff-native:21':'empty resolver or array instead of list envelope',
  'mcp-native-protocol:15':'injected DLL replies for session IDs and initialization',
  'mcp-native-events:24':'injected invalid event callback and JS ReadableStream lock',
  'mcp-dispatch:16':'forged server index or tool from resolver callback',
  'mcp-native-batch:15':'forged method or notification promotion from planner',
  'mcp-native-names:25':'duplicate, malformed or truncated callback name list',
  'mcp-stream:47':'invalid decoder frame and TS close-once callback order',
  'model-order:16':'invalid u32 output permutation from injected ranker',
  'provider-payload:19':'substituted model, stream, messages or output from converter'
}
for (const [id,reason] of Object.entries(retiredCallbacks)) {
  if (!cases.some(c=>c.id===id) || decisions.has(id)) throw Error('Invalid callback case '+id)
  decisions.set(id,['obsolete','Retired TS/DLL boundary only / '+reason])
}
tested('ported','cancelling_one_waiter_leaves_the_other_key_active','core:75')
tested('ported','redact_bearer_tokens_in_activity_errors','core:77')
tested('ported','retries_and_crlf_complete_once_while_short_nonstream_replies_fail','core:208 core:420')
tested('ported','dashboard_reports_client_and_compatible_shapes_without_messages_or_keys','core:263')
tested('ported','failed_proxy_then_direct_bills_two_routes_but_only_one_request','token-reservation:306 core:415')
tested('ported','one_model_failure_after_retries_creates_one_fault_and_one_cooldown','core:247')
tested('ported','explicit_quota_stops_retries_until_the_dashboard_disables_cooldowns','core:60 core:62')
tested('ported','remote_restore_keeps_local_programs_and_rejects_machine_setting_injection','backup:77 backup:89')
tested('ported','forbidden_backup_properties_leave_the_profile_and_vault_unchanged','backup:113')
tested('ported','server_cookie_requires_fresh_password_for_both_backup_actions','backup:139')
tested('ported','restored_idle_surfshark_stays_selected_without_dispatching_direct','backup:50')
tested('ported','model_checks_count_answers_and_skip_only_resting_models','model-checks:21 model-checks:31')
tested('ported','model_only_checks_continue_but_unknown_limits_stop','model-checks:36 model-checks:44 model-checks:55')
tested('ported','joining_stopping_and_disabling_a_batch','model-checks:73')
tested('ported',['paused_routes_stop_checks_before_dispatch','joining_stopping_and_disabling_a_batch'],'model-checks:63')
tested('ported','oldest_check_first_and_legacy_opt_in_never_enables_kilo','model-checks:80 model-checks:108 kilo:181')
tested('ported','automatic_checks_wait_for_provider_limits_but_not_model_limits','model-checks:90 model-checks:101')
tested('ported','paused_routes_keep_their_saved_order_even_when_backups_are_enabled','model-checks:124')
tested('ported','paused_routes_keep_their_saved_order_even_when_backups_are_enabled','model-checks:130')
tested('ported','dashboard_checks_save_pins_interval_and_visible_stop_state','model-checks:137')
tested('ported','compatible_omissions_keep_recent_success_and_revive_absent_models','core:212 core:220 core:225')
tested('ported',['circuit_requires_a_standby_and_caps_repeated_cooldowns','cancelled_delivery_and_background_catalog_never_open_the_circuit','repeated_transport_failures_rest_the_proxy_and_recover_on_direct','one_model_failure_after_retries_creates_one_fault_and_one_cooldown'],'core:230')
tested('ported',['overlapping_discoveries_and_dashboard_edits_discard_stale_responses','provider_edit_during_earlier_fetch_skips_the_queued_request'],'catalog-races:18 catalog-races:65')
tested('ported','overlapping_discoveries_and_dashboard_edits_discard_stale_responses','catalog-races:30 catalog-races:43 catalog-races:84')
tested('ported','refresh_keeps_learned_limits_and_ranking_without_freezing_advertised_limits','catalog-races:52')
tested('ported','vault_preserves_grant_scope_when_catalog_ids_disappear_or_collide','key-accounting-regressions:59')
tested('ported','broken_connection_charges_one_estimate_and_releases_capacity','key-accounting-regressions:70')
tested('ported','usage_debits_only_answer_fields_and_accepts_explicit_terminal_zero','key-accounting-regressions:80 key-accounting-regressions:90')
tested('ported','cancelled_answers_debit_both_limits_once_per_attempt','key-accounting-regressions:102 key-accounting-regressions:167')
tested('ported','only_complete_final_usage_replaces_observed_estimates','key-accounting-regressions:118 key-accounting-regressions:179')
tested('ported',['transport_error_after_finish_invalidates_low_usage_before_done','clean_eof_after_finish_without_done_retains_final_usage'],'key-accounting-regressions:187')
tested('ported','next_waiter_sees_previous_charge_before_dispatch','key-accounting-regressions:198')
tested('ported','split_crlf_and_unterminated_done_are_observed_exactly_once','core:203')
tested('ported','signed_dashboard_sessions_revoke_and_lock_out_failed_logins','core:749')
tested('ported','diagnostics_merge_bounded_request_details_and_list_short_grants','core:817')
tested('ported','scoped_keys_from_admin_crud_enforce_limits_and_rotation','core:837')
tested('ported',['global_proxy_failure_only_reaches_direct_when_permitted','route_labels_survive_uri_decoding_without_leaking_proxy_urls'],'core:855')
tested('ported','metrics_and_prometheus_require_dashboard_credentials','core:914')
tested('ported','dashboard_cookie_matches_legacy_vectors_at_expiry_and_revocation','dashboard-session:5')
tested('ported',['dashboard_login_and_key_windows_expire_independently','actual_gateway_uses_separate_login_and_key_buckets_per_peer'],'dashboard-throttle:5')
// Axum constructs static response headers. There is no JS setHeader callback to throw.
// Check estimate settlement on broken dispatch and drop the queued handler before admission.
tested('ported',['broken_connection_charges_one_estimate_and_releases_capacity','cancelling_queued_inference_does_not_consume_the_active_hold'],'token-reservation:204')
tested('ported','dashboard_mount_redirects_and_isolates_assets','dashboard-path:34 dashboard-path:39 dashboard-path:59 dashboard-path:63')
tested('ported','dashboard_mount_preserves_admin_sessions_and_api_guards','dashboard-path:43 dashboard-path:52')
tested('ported','mount_accepts_only_safe_segments','dashboard-path:68')
tested('ported',['bridge_http_and_connect_via_mock_socks5','authenticated_socks_preserves_remote_domain_and_returns_bad_gateway_on_refusal'],'core:716 core:731')
tested('ported','mcp_http_authentication_precedes_parsing_and_notification_sessions','mcp:47 mcp:140 mcp:162')
tested('ported','builtin_reports_and_hub_switches_follow_saved_configuration','mcp:58 mcp:134')
tested('ported','mcp_batches_bound_input_and_ignore_notifications_in_order','mcp-native-batch:22')
tested('ported','edits_keep_remote_credentials_on_same_origin_only','mcp-connection:32')
tested('ported','local_reply_keeps_split_unicode','mcp-connection:81')
tested('ported','program_edits_preserve_only_known_masks_and_respect_local_permission','mcp-editor:22')
tested('ported','import_honors_disabled_transport_and_literal_arguments','mcp-editor:12')
tested('ported',['trims_prefixes_and_reserves_the_builtin_namespace','adapter_contracts'],'mcp-editor:6')
tested('ported','assigned_suffix_cannot_shadow_another_mcp_tool','mcp-native-names:15')
tested('ported','split_events_stop_on_matching_unicode_answer_and_drop_source','mcp-native-events:9 mcp-stream:37')
tested('ported',['settings_replacement_supersedes_backoff_and_pending_work','adapter_contracts'],'mcp-lifecycle:7 mcp-lifecycle:18')
tested('covered','ranking_respects_enablement_priority_and_stable_ties','mcp-builtin-policy:5')
tested('ported','mcp_route_projection_preserves_the_requested_destination','mcp-builtin-policy:12')
tested('ported',['refresh_publishes_only_latest_enabled_server_revision','blocked_mcp_catalog_is_cancelled_by_new_refresh_address_change_or_disable'],'mcp-refresh:5 mcp-connection:54')
tested('ported',['import_names_and_environment_do_not_overwrite_saved_entries','import_honors_disabled_transport_and_literal_arguments','dashboard_import_keeps_disabled_servers_and_reports_bad_entries'],'mcp:126')
tested('partial',['command_inherits_only_public_environment','program_edits_preserve_only_known_masks_and_respect_local_permission'],'mcp:105')
tested('ported','readiness_intersects_model_routes_with_active_key_grants','readiness-regressions:28 readiness-regressions:36 readiness-regressions:44 readiness-regressions:60')
tested('ported','disabled_expired_and_spent_keys_do_not_supply_grants','readiness-regressions:54 checklist:47')
tested('ported',['readiness_intersects_model_routes_with_active_key_grants','disabled_expired_and_spent_keys_do_not_supply_grants'],'checklist:24')
tested('ported','readiness_matches_qualified_and_upstream_grants_without_suffix_collisions','readiness-regressions:66 readiness-regressions:79')
tested('ported','paused_and_warming_diagnostics_and_stable_provider_warnings','readiness-regressions:91 readiness-regressions:107 checklist:59 checklist:63 checklist:70')
tested('ported','readiness_previews_never_take_a_global_or_provider_turn','readiness-regressions:114')
tested('ported','checklist_limits_warp_to_assigned_routes_and_offers_resume','checklist:30 checklist:38')
tested('ported','acknowledgement_derives_current_warning_text_and_refuses_blockers','checklist:53 checklist:75')
tested('ported','masked_mcp_query_restores_only_same_origin_credentials','backend-state-regressions:74')
tested('ported','builtin_reports_and_hub_switches_follow_saved_configuration','backend-state-regressions:82')
tested('ported','mcp_http_authentication_precedes_parsing_and_notification_sessions','bugfix-batch:118')
tested('ported','dashboard_persists_custom_prefix_pins_and_clear_without_silent_fallback','provider-route:17 provider-route:31')
tested('ported','shared_relay_selection_rotation_and_latency_are_provider_specific','core:658 provider-route:44 provider-route:53 provider-route:62')
tested('ported','warp_endpoint_split_and_port_commit_as_one_change','core:971 core:980 warp-helper:29 warp-helper:64')
tested('ported','warp_helper_paths_require_manager_or_desktop_and_status_matches','warp-helper:12')
tested('ported','warp_helper_paths_require_manager_or_desktop_and_status_matches','warp-helper:23 core:926')
tested('ported','route_test_refuses_invalid_targets_before_dispatch_and_describes_failed_connections','core:963 route-test:61')
tested('ported','rejected_settings_are_atomic_and_accepted_limits_resize_admission','core:666')
tested('covered','validate_authorities','backend-state-regressions:38')
tested('ported','logbook_start_records_version_and_socket_only','logbook:18')
tested('ported','logbook_pages_counts_search_and_exports_follow_event_order','logbook:40 logbook:54')
tested('ported',['logbook_pages_counts_search_and_exports_follow_event_order','authenticated_event_filters_keep_chip_counts_and_match_literal_detail_text'],'logbook:22')
tested('ported','logbook_redacts_generated_keys_in_messages_and_provider_fields_before_disk','logbook:48')
tested('ported',['maps_admin_actions_console_tags_and_log_queries','logbook_pages_counts_search_and_exports_follow_event_order'],'logbook:59')
tested('ported','logbook_reports_approved_actions_and_refusals_without_request_data','logbook:65')
tested('ported',['logbook_pages_counts_search_and_exports_follow_event_order','logbook_reports_approved_actions_and_refusals_without_request_data'],'logbook:78')
tested('ported',['analytics_markers_never_grant_admin_access','logbook_pages_counts_search_and_exports_follow_event_order','authenticated_event_filters_keep_chip_counts_and_match_literal_detail_text'],'logbook:88')
tested('partial',['analytics_markers_never_grant_admin_access','diagnostics_merge_bounded_request_details_and_list_short_grants'],'logbook:100')
tested('ported','manual_groups_keep_pins_skip_tried_and_separate_provider_readiness','psiphon:51 psiphon:56 psiphon:61 psiphon:68 psiphon:78 surfshark:59')
tested('partial','manual_groups_keep_pins_skip_tried_and_separate_provider_readiness','psiphon:159 psiphon:163 surfshark:136')
tested('ported',['manual_groups_keep_pins_skip_tried_and_separate_provider_readiness','disconnected_manual_routes_refuse_dispatch_and_dashboard_checks_by_name'],'psiphon:155 psiphon:192 surfshark:165')
tested('ported','idle_psiphon_settings_validate_and_keep_reported_and_chosen_regions_distinct','psiphon:209 psiphon:302 psiphon:307 psiphon:320')
tested('ported',['idle_psiphon_settings_validate_and_keep_reported_and_chosen_regions_distinct','disconnected_vpn_configuration_reports_missing_prerequisites'],'psiphon:214')
tested('ported','idle_and_explicit_psiphon_stops_respect_the_previous_enabled_route','psiphon:196')
tested('ported',['classifies_scopes_and_splits_virtual_ids','discovery_uses_the_same_provider_scope_as_inference'],'psiphon:224')
tested('covered','discovers_bundled_psiphon_surfshark_and_warp_binaries','psiphon:231')
tested('ported','surfshark_catalog_edits_preserve_selection_until_a_valid_refresh','surfshark:181 surfshark:199')
tested('ported','disconnected_vpn_configuration_reports_missing_prerequisites','surfshark:191')
tested('ported','builds_merged_psiphon_surfshark_and_usque_configs','surfshark:80 surfshark:99')
tested('ported','diagnostics_hide_both_wireguard_keys_without_profile_access','surfshark:94')
tested('ported',['group_tests_are_isolated_and_distinguish_provider_wide_refusals','mixed_group_probes_clear_stale_marks_and_leave_the_route_usable'],'psiphon:177 surfshark:142')
tested('ported',['successful_kilo_group_check_clears_only_the_tested_service','mixed_group_probes_clear_stale_marks_and_leave_the_route_usable'],'surfshark:150')
tested('covered','surfshark_live_request_tries_all_connected_locations_and_marks_spent_until_working_one_answers','surfshark:116')
tested('partial',['manual_groups_keep_pins_skip_tried_and_separate_provider_readiness','surfshark_live_request_tries_all_connected_locations_and_marks_spent_until_working_one_answers'],'surfshark:108 surfshark:121')
tested('ported','workspace_input_requires_one_plain_user_message_without_tools','freebuff:300')
tested('ported','workspace_pending_journal_accepts_only_local_json_filenames','freebuff:564')
tested('partial','workspace_confirms_completion_and_deduplicates_history','freebuff:351 freebuff:601')
tested('ported','socks_registry_caps_busy_listeners_and_keeps_accepted_connections','bugfix-batch:61')
tested('ported','atomic_install_replaces_complete_file_without_temporary_siblings','bugfix-batch:97')
tested('ported','provider_kind_is_immutable_and_only_local_relays_allow_http','bugfix-batch:103')
tested('ported','live_log_cursor_drains_bursts_without_skipping_unread_rows','bugfix-batch:123')
tested('ported','proxy_list_refuses_a_private_redirect_before_a_second_fetch','bugfix-batch:133')
tested('ported','routing_counts_tool_history_and_text_but_excludes_image_data','capability-auto:30')
tested('ported','capability_reasons_respect_unknown_limits','capability-auto:38')
tested('ported','preview_agrees_with_inference_on_tools_and_explicit_models','capability-auto:46 capability-auto:51 capability-auto:69 capability-auto:77')
tested('ported','automatic_capability_filters_relax_only_when_nothing_matches','capability-auto:56 capability-auto:64')
tested('ported','disabled_provider_returns_model_not_found_before_dispatch','core:639')
tested('ported','local_unavailability_does_not_penalize_a_model','core:628')
tested('ported','pool_rotates_deep_ready_peers_and_records_a_model_refusal','core:890')
tested('partial',['pool_rotates_deep_ready_peers_and_records_a_model_refusal','model_probe_health_does_not_leak_between_providers'],'core:873')
tested('partial','pool_standby_restores_the_original_route_after_reselection','core:558')
tested('ported','all_configured_provider_paths_migrate_once_and_conflicts_preserve_both_files','v2-storage:85 v2-storage:113')
tested('ported','conflict_in_another_folder_prevents_any_move','v2-storage:100')
tested('ported',['provider_secrets_are_isolated_from_manifest_and_custom_names_are_hashed','interrupted_switch_cleans_only_new_files'],'v2-storage:34')
tested('ported','interrupted_switch_cleans_only_new_files','v2-storage:55')
tested('ported','invalid_inputs_or_lost_key_cannot_replace_settings','v2-storage:75')
tested('ported','snapshot_is_independent_and_never_overwritten','v2-storage:67')
tested('ported','restore_validates_mcp_identities_and_keeps_local_programs_for_old_backups','backend-state-regressions:66')
tested('partial','restore_validates_mcp_identities_and_keeps_local_programs_for_old_backups','backend-state-regressions:55')
tested('ported',['previews_normalize_client_requests_and_require_admin_access','preview_agrees_with_inference_on_tools_and_explicit_models'],'route-preview:45 route-preview:54 route-preview:103')
tested('ported','previews_resolve_priority_before_grants_and_keep_chain_positions','route-preview:41 route-preview:60 route-preview:89')
tested('ported','preview_explains_pinned_route_failure_and_grant_before_backup_without_sending','route-preview:26 route-preview:37')
tested('ported','previews_match_scoped_qwenwork_aliases_without_exposing_the_prompt','route-preview:71')
tested('ported','automatic_capability_filters_relax_only_when_nothing_matches','review-integration:87')
tested('ported','preview_and_dispatch_reach_a_fourth_model_after_unavailable_routes','review-integration:94')
tested('ported','preview_uses_composed_tools_and_the_selected_client_key','review-integration:105')
tested('ported','invalid_chains_cannot_change_saved_settings','chains:38')
tested('ported','chain_save_edit_disable_and_delete_are_visible_to_clients','chains:51 chains:101')
tested('ported','chain_skips_refusals_in_order_and_reports_the_answering_model','chains:64')
tested('ported','chain_enforces_grants_cooldowns_and_caller_errors','chains:76 chains:84 chains:111')
tested('ported','failed_chain_reports_last_error_then_explains_unavailability','chains:91')
tested('ported','gateway_repairs_split_arguments_and_preserves_valid_argument_bytes','toolargs-gateway:37 toolargs-gateway:43 toolargs-gateway:47 toolargs-gateway:51 toolargs-gateway:57')
tested('ported','missing_choices_or_embedded_errors_cannot_be_completed_by_done','toolargs-gateway:67 review-integration:57')
tested('ported','missing_choices_or_embedded_errors_cannot_be_completed_by_done','toolargs-gateway:75')
tested('ported','lone_cr_framing_survives_both_gateway_delivery_modes','review-integration:70')
tested('ported','direct_consent_cooldown_and_provider_restrictions_are_independent','network-eligibility:7 network-eligibility:16 network-eligibility:26')
tested('ported',['upgrade_legacy_database_once','schema_upgrade_keeps_larger_hours_and_backfills_missing_model_key_and_account_totals'],'metrics-route:40 native-schema:10')
tested('ported',['exact_cutoff_excludes_future_detail_and_groups_by_route','dashboard_counts_exit_and_key_traffic_and_excludes_future_detail'],'metrics-route:15 metrics-route:77')
tested('ported',['failure_summary_excludes_cancellations_and_counts_provider_links','dashboard_counts_exit_and_key_traffic_and_excludes_future_detail'],'metrics-route:24')
tested('ported',['previous_and_current_windows_keep_only_recoverable_pruned_traffic','dashboard_hydration_recovers_pruned_hours_without_double_counting'],'metrics-route:62')
tested('ported',['legacy_node_envelope_opens_and_rejects_wrong_password','emit_synthetic_backup_for_node_interop'],'native-kdf-crypto:29')
tested('ported','retired_projection_headers_never_authorize_or_change_public_protocols','protocol-projection:51 protocol-projection:58 protocol-projection:77 protocol-projection:87 protocol-projection:106 protocol-projection:139')
tested('ported','relay_rejects_bad_inputs_and_unconfirmed_ownership','relay-deploy:38 relay-deploy:121 relay-deploy:131')
tested('ported','worker_cleanup_requires_confirmed_creation','relay-deploy:108 relay-deploy:114 relay-deploy:145')
tested('ported','netlify_upload_sequence_and_cleanup','relay-deploy:51')
tested('ported','deno_failed_revision_removes_only_newly_created_app','relay-deploy:231')
tested('ported','stored_zip_matches_independent_crc_and_directory_offsets','relay-deploy:71')
tested('ported','vercel_runtime_payload_polling_and_build_errors','relay-deploy:26 relay-deploy:34 relay-deploy:78')
tested('ported','vercel_plan_team_scope_pagination_and_limits','relay-deploy:42')
tested('ported','worker_secret_binding_and_consecutive_status_checks','relay-deploy:96')
tested('ported','deno_publish_poll_verify_and_delete','relay-deploy:208')
tested('ported','cancellation_during_worker_ping_or_delay_cleans_up_once','relay-deploy:153 relay-deploy:177')
tested('ported','interrupted_upload_never_deletes_unconfirmed_resources','relay-deploy:191')
tested('ported','relay_admin_tokens_are_opt_in_masked_reusable_and_revocable','deploy-token:37 deploy-token:51 deploy-token:59 deploy-token:68')
tested('ported','rejected_platform_token_is_redacted_and_never_remembered','deploy-token:45 deploy-token:75')
tested('ported','public_hosts_reject_embedded_private_addresses_and_limit_many_ranges','review-fixes:16 review-fixes:22')
tested('ported','trusted_chain_counts_from_the_right_and_defaults_to_peer','review-fixes:28')
tested('ported','edits_keep_explicit_pins_but_never_carry_credentials_to_other_hosts','review-fixes:36 review-fixes:97')
tested('covered',['active_and_last_permanent_exits_cannot_be_disabled','protect_last_provider_exit_including_legacy_and_paused_pins'],'review-fixes:48')
tested('ported','edits_keep_remote_credentials_on_same_origin_only','review-fixes:59')
tested('covered','masked_mcp_query_restores_only_same_origin_credentials','review-fixes:67')
tested('ported','key_deletion_revokes_live_and_saved_mcp_grants_without_disabling_open_servers','review-fixes:74')
tested('ported','batch1_and_batch2_routes_enforce_auth_guards_and_persist_state','review-fixes:85')
tested('ported','web_reader_finishes_once_on_split_utf8_eof_or_sentinel','freebuff-web-reader:16')
tested('ported','web_reader_releases_upstream_on_errors_and_cancellation','freebuff-web-reader:27 freebuff-web-reader:39 freebuff-web-reader:50 freebuff-web-reader:60')
tested('ported','web_frames_keep_thread_ids_tool_indices_reasoning_and_failure_state','freebuff:251 freebuff:571')
tested('ported','relay_admin_rejects_mismatched_accounts_without_network','relay-manage:64')
tested('ported','relay_admin_tokens_stay_scoped_when_saving_and_forgetting','relay-manage:76')
tested('ported',['relay_admin_updates_keep_existing_sites_and_workers_on_failure','vercel_admin_preserves_name_access_region_and_team','worker_cleanup_requires_confirmed_creation'],'relay-manage:91')
tested('ported','relay_removal_checks_dependencies_legacy_names_and_provider_refusal','relay-manage:114')
tested('ported','vercel_admin_preserves_name_access_region_and_team','relay-manage:160 relay-manage:167')
tested('ported','gateway_stop_and_restart_cancel_pending_startup_and_renewal_timers','https-lifecycle:113 https-lifecycle:120')
tested('ported','cancelled_ip_preflight_does_not_save_or_begin_issuance','https-lifecycle:141')
tested('ported','stale_failed_issuance_preserves_new_configuration_and_stop_drops_request','https-lifecycle:132 https-lifecycle:152')
tested('ported','issues_and_renews_certificate_against_loopback_mock_acme_ca','https-lifecycle:160')
tested('ported','serves_live_https_with_hsts_over_loopback','https-lifecycle:109 https-rollback:36')
tested('ported','serves_live_https_with_hsts_over_loopback','https-rollback:23')
tested('ported','stopped_install_ignores_late_bind_success_and_failure','https-lifecycle:176')
tested('ported','stop_during_directory_dns_blocks_concurrent_apply_and_drops_lookup','https-lifecycle:124')
const tlsRecovery='registered_tls_requires_complete_readable_pair_and_survives_managed_rebind_failure'
const tlsDisable='disable_serializes_changes_and_retains_live_tls_when_vault_is_unavailable'
tested('ported',tlsRecovery,'https-rollback:44')
tested('ported',[tlsRecovery,'gateway_stop_and_restart_cancel_pending_startup_and_renewal_timers'],'https-lifecycle:167')
tested('ported','failed_managed_apply_releases_temporary_listener_and_warns_once','https-lifecycle:103')
tested('ported',tlsDisable,'security-boundary-regressions:22 security-boundary-regressions:51')
tested('ported','failed_challenge_bind_and_issuance_keep_actual_redirect_and_saved_port','https-lifecycle:92')
tested('ported',['gateway_stop_and_restart_cancel_pending_startup_and_renewal_timers',tlsRecovery,'serves_live_https_with_hsts_over_loopback'],'https-lifecycle:183')
tested('ported','legacy_pair_journal_wins_over_mixed_files_and_inline_values','https-rollback:60')
tested('ported','removed_freebuff_accounts_cannot_publish_late_catalogs','freebuff-catalog-cache:39')
tested('ported','freebuff_inventory_efforts_availability_and_fallback_order','freebuff:112')
tested('ported','prepare_payload_rewrites_history_and_omits_tools_when_empty','freebuff-wire:80 freebuff-wire:112 freebuff-wire:124')
tested('partial','translate_call_splits_bulk_read_and_replace','freebuff-wire:178 freebuff-wire:220')
tested('partial',['live_catalog_filters_future_rows_and_prefers_exact_over_alias','clearing_models_preserves_the_stale_limit_until_account_removal'],'freebuff:788')
tested('partial','cookie_probe_marks_country_block_and_preserves_economy','freebuff-native-probe:106')
tested('partial',['bearer_probe_classifies_blocked_status_and_validates_extras','bearer_probe_ignores_malformed_streak_and_cloud_turns'],'freebuff-native-probe:151')
tested('ported','direct_and_proxied_streams_release_the_socket_when_cancelled','compatible-transport:19 compatible-transport:113')
tested('ported','catalog_refusal_and_transport_failure_are_distinct_and_never_replay','compatible-transport:43 compatible-transport:81 compatible-transport:104')
tested('ported',['catalog_refusal_and_transport_failure_are_distinct_and_never_replay','direct_and_proxied_streams_release_the_socket_when_cancelled'],'compatible-transport:62')
tested('ported','relay_redirect_and_pooled_refusal_do_not_replay_or_mix_secrets','compatible-transport:129 compatible-transport:146')
tested('ported',['login_redirect_never_replays_a_deepai_key','deepai_generation_keeps_keys_scoped'],'compatible-transport:165')
tested('ported','structured_schema_file_parts_and_explicit_tool_preferences','protocol-regressions:14')
tested('ported',['deferred_ids_and_original_tool_names_survive_parallel_streams','multiline_reasoning_reaches_the_collected_message'],'protocol-regressions:26')
tested('ported','forced_custom_tool_survives_core_trimming','protocol-regressions:46')
tested('partial','deferred_ids_and_original_tool_names_survive_parallel_streams','protocol-regressions:142')
tested('ported','deferred_ids_and_original_tool_names_survive_parallel_streams','protocol-regressions:161')
tested('ported','invalid_https_admin_requests_preserve_the_vault_and_listener_state','core:938')
tested('ported','dashboard_custom_tls_roundtrip_sets_secure_sessions_and_restores_http','core:943')
tested('ported','warp_preflight_rejects_missing_directory_and_non_executable_helpers','warp-helper:78 core:996')
tested('partial','warp_preflight_rejects_missing_directory_and_non_executable_helpers','core:1002')
tested('partial','registration_errors_prefer_the_cause_over_invocation_noise','warp-helper:36')
tested('ported','warp_failures_explain_resets_timeouts_dns_and_early_closes','warp-helper:54 warp-helper:71')
tested('ported','named_output_limit_wordings_match_the_legacy_extractor','output-limit:9')
tested('ported','named_and_unnamed_output_retries_learn_once_and_preserve_smaller_aliases','output-limit:16 output-limit:24 output-limit:40')
tested('ported','known_ceiling_clamps_all_aliases_and_converted_responses','output-limit:32 output-limit:51')
tested('ported','readiness_distinguishes_paused_missing_providers_and_unusable_keys','readiness:12 readiness:19')
tested('ported','readiness_explains_direct_exclusion_and_single_pinned_route_cooldown','readiness:25 readiness:31 spread:51')
tested('covered','readiness_previews_never_take_a_global_or_provider_turn','readiness:36')
tested('ported','legacy_single_strategy_cycles_three_routes_without_direct_by_default','spread:15')
tested('ported','dashboard_spread_switch_changes_only_on_boolean_input','spread:44')
tested('ported','incomplete_compatible_pages_cannot_retire_models_and_picker_bounds_are_independent','compatible-refresh:12 compatible-refresh:18 compatible-refresh:27 compatible-refresh:34')
tested('partial','catalog_policy_keeps_private_fields_out_and_respects_authoritative_reasoning','catalog-capabilities:7')
tested('ported',['compatible_aliases_precede_history_and_honor_learned_limits','catalog_policy_keeps_private_fields_out_and_respects_authoritative_reasoning'],'catalog-capabilities:18 catalog-capabilities:35')
tested('ported','catalog_policy_keeps_private_fields_out_and_respects_authoritative_reasoning','catalog-capabilities:27')
tested('ported','compatible_explicit_flags_win_and_invalid_aliases_are_skipped','catalog-capabilities:47 catalog-capabilities:56')
tested('ported','failed_vault_file_replacement_preserves_directory_and_removes_candidate','backend-state-regressions:23')
tested('ported','bulk_deletion_invalidates_pending_checks_and_allows_new_discovery','backend-state-regressions:16')
tested('ported','webhook_errors_are_private_even_without_optional_provider_secrets','backend-state-regressions:32')
tested('ported','current_password_checks_share_login_failures_and_clear_only_on_commit','backend-state-regressions:46')
tested('ported','manual_webhook_waits_and_distinguishes_invalid_settings_from_private_delivery_errors','core:1021')
tested('ported','webhook_notice_delivery_filters_duplicates_masks_settings_and_tracks_unread','core:897')
tested('ported',['dashboard_checks_actual_listener_scheme_and_case_insensitive_host','tls_dashboard_rejects_plaintext_or_ambiguous_origins','serves_live_https_with_hsts_over_loopback'],'gateway-origin-regressions:17')
tested('ported','serves_only_compiled_files','csp-font:26')
tested('ported','credential_inheritance_requires_same_origin_for_both_remote_transports','security-boundary-regressions:8')
tested('ported','unlimited_gateway_and_key_admit_fifty_without_waiters','no-limit:6')
tested('ported','full_queue_rejects_global_and_per_key_excess_independently','no-limit:13')
tested('ported',['every_profile_gets_one_client_key_and_no_old_default_limits','dashboard_defaults_match_admission_and_inference_without_overriding_saved_values'],'no-limit:23')
tested('ported','legacy_concurrency_defaults_migrate_once_and_keep_explicit_choices','no-limit:27')
tested('partial','dashboard_defaults_match_admission_and_inference_without_overriding_saved_values','cooldown-default:8 cooldown-default:16')
tested('ported','explicit_extra_ids_survive_restricted_discovery_without_overwriting_selected_metadata','discovery-selection:23')
tested('ported','workbuddy_selection_keeps_basic_models_and_requires_opt_in_for_paid_variants','discovery-selection:10')
tested('partial','qwen_selection_keeps_advertised_windows_and_ignores_duplicate_choices','discovery-selection:17')
tested('ported','compatible_pages_distinguish_next_and_previous_links_without_following_them','compatible-page:18')
tested('ported','dashboard_default_key_changes_only_on_explicit_selection','provider-models:72')
tested('ported','unsaved_picker_checks_upstream_status_without_saving_or_echoing_keys','provider-models:30')
tested('ported','saved_picker_keeps_keys_on_origin_and_refreshes_selected_and_extra_models','provider-models:40')
tested('ported','direct_spread_respects_provider_scope_and_ignores_spent_relays','spread:24 spread:32 spread:38')
tested('ported','rotation_uses_only_eligible_exits_and_respects_direct_fallback_permission','rotation-exhausted:9 rotation-exhausted:16 rotation-exhausted:22 rotation-exhausted:31')
tested('ported','provider_backup_consent_is_required_for_spent_single_route','rotation-exhausted:40')
tested('ported','auto_dispatch_skips_paused_provider_and_reports_final_resting_route','fallback-skip:28 fallback-skip:33')
tested('ported','route_errors_are_plain_bounded_and_redacted','route-errors:11')
tested('ported','route_pause_persists_plain_status_and_logs_redacted_failure_only_after_commit','route-errors:24')
tested('ported','provider_limit_messages_distinguish_evidence_and_count_large_requests','route-errors:33 route-errors:42')
tested('ported','diagnostic_counts_include_text_and_environment_structure_without_prompt_content','diagnostics:14 diagnostics:23')
tested('ported','diagnostic_headers_keep_only_validated_metadata_and_short_identity_digests','diagnostics:30')
tested('ported','response_metadata_is_scoped_to_dispatched_request_and_taken_once','diagnostics:46')
tested('ported',['dashboard_records_one_redacted_attempt_for_a_limited_generation','response_metadata_is_scoped_to_dispatched_request_and_taken_once','dashboard_reports_client_and_compatible_shapes_without_messages_or_keys'],'diagnostics:52')
tested('ported','busy_port_is_skipped_without_touching_its_listener','warp:8')
tested('ported','warp_pool_uses_requested_port_unless_reserved_and_never_wraps','warp:18')
tested('partial','inspecting_warp_readiness_does_not_consume_a_pool_turn','warp-pin:134')
tested('partial','three_consecutive_misses_request_one_stop_and_only_exit_removes_the_tunnel','warp-monitor:14')
tested('partial','deliberate_stop_and_late_exit_do_not_remove_reused_ports','warp-monitor:24')
tested('ported','dashboard_reconnect_recovers_missing_enabled_http_server_and_never_overrides_disable','mcp-connection:69')
tested('ported',['catalogs_follow_cursors_on_one_session_and_reject_duplicate_pages_atomically','blocked_mcp_catalog_is_cancelled_by_new_refresh_address_change_or_disable'],'mcp-client-control:12')
tested('ported','each_chunk_renews_silence_budget_across_all_three_formats','stream-idle-wall:29')
tested('ported','idle_timeout_closes_each_protocol_with_one_failure','stream-idle-wall:36')
tested('ported','paused_downstream_suspends_idle_until_next_read_then_times_out_once','dispatch-deadline:12')
tested('ported',['dropping_paused_or_pending_body_cancels_once','demand_controls_reads_until_one_terminal_frame'],'dispatch-deadline:35')
tested('partial','silent_reader_is_released_before_timeout_frame_drains','dispatch-deadline:26')
tested('ported',['overrides_only_top_level_fields','bounded_and_fail_closed','only_reduce_the_requested_size'],'compatible-chat:49')
tested('ported','authenticated_retry_keeps_upstream_streaming_and_bills_each_dispatch','compatible-chat:25')
tested('ported','cancelling_queued_inference_does_not_consume_the_active_hold','compatible-chat:40')
tested('ported','qwen_explicit_quota_is_authoritative_and_projection_excludes_identity','qwenwork-quota:5')
tested('partial','qwen_explicit_quota_is_authoritative_and_projection_excludes_identity','qwenwork-quota:13')
tested('ported','workbuddy_package_totals_are_atomic_in_both_regions','workbuddy-balance:5')
tested('ported','kilo_free_catalog_filters_safety_paid_audio_and_keeps_chat_metadata','kilo:67')
tested('ported','dashboard_rejects_deleting_builtins_and_retains_saved_providers','kilo:81')
tested('ported','kilo_uses_only_saved_auth_and_retries_large_output_once','kilo:89 kilo:107')
tested('ported','kilo_paid_auth_retires_only_the_missing_model','kilo:96')
tested('ported','kilo_busy_model_rests_two_minutes_without_pausing_others','kilo:101')
tested('ported','independent_notice_readers_keep_interleaved_fragments_and_ignore_old_alerts','network-regressions:311')
tested('ported','overlapping_exit_lookups_share_a_claim_and_late_results_cannot_replace_new_instance','network-regressions:337')
tested('ported','psiphon_status_excludes_starting_regions_and_preserves_service_readiness','psiphon:173')
tested('covered','check_rank_prefers_opencode_check_models','check-models:5')
tested('ported','dashboard_checks_list_then_chat_with_saved_auth_and_keep_models_unchanged','route-test:30 route-test:48 route-test:67')
tested('partial','dashboard_checks_list_then_chat_with_saved_auth_and_keep_models_unchanged','route-test:37 route-test:43')
tested('ported','inspection_never_creates_a_profile_or_migrates_activity_or_moves_a_bad_vault','backend-state-regressions:87 bugfix-batch:85')
tested('partial','inspection_never_creates_a_profile_or_migrates_activity_or_moves_a_bad_vault','bugfix-batch:90')
tested('ported','auto_retires_gone_model_and_answers_with_the_next_candidate','bugfix-batch:44')
tested('ported','collected_chat_allows_sustained_output_and_returns_504_on_silence','bugfix-batch:35')
tested('ported','rejected_source_edits_keep_vault_bytes_and_builtin_selection_unchanged','proxy-sources-atomic:12')
tested('ported','import_candidates_reject_scheme_and_endpoint_drift_before_scheduling','proxy-safety:117 proxy-safety:134')
tested('ported','web_events_retain_thread_and_slots_until_terminal_error','freebuff-native-stream:9')
const workerFixture = 'scripts/check-mail-worker.mjs'
if (!readFileSync(workerFixture,'utf8').trim()) throw Error('Missing worker fixture')
for (const line of [39,48,75,89]) decisions.set('mail-worker:'+line,['ported',workerFixture+' (local MIME and KV fixtures)'])
decisions.set('mail-worker:124',['partial',workerFixture+' (CSS and code selection only, native polling outstanding)'])
tested('ported','deepai_sse_only_reports_real_completion_and_preserves_utf8','deepai-native-reply:9')
tested('ported',['deepai_sse_only_reports_real_completion_and_preserves_utf8','deepai_rejects_early_failure_and_cancellation_does_not_clear_history'],'deepai-pool:412')
tested('ported',['deepai_pkce_uses_random_url_safe_verifiers_and_s256','deepai_login_pkce_callback_exchanges_and_enrolls_account'],'deepai-protocol:100')
tested('ported',['deepai_manual_exchange_retries_transient_errors_only_and_is_single_use','deepai_login_v2_404_falls_back_to_v1_with_code_verifier_and_records_errors'],'deepai-protocol:110')
tested('ported',['deepai_login_pkce_callback_exchanges_and_enrolls_account','deepai_manual_exchange_retries_transient_errors_only_and_is_single_use','deepai_pasted_callback_url_checks_state_and_rejects_reuse'],'deepai-protocol:155')
tested('ported','deepai_manual_exchange_retries_transient_errors_only_and_is_single_use','deepai-protocol:197')
tested('ported','large_auto_catalog_reports_the_same_winner_and_bounds_skips','followup-integration:37 followup-integration:47 followup-integration:53')
tested('ported','explicit_single_answer_and_missing_second_choice_have_distinct_endings','followup-integration:60 followup-integration:67')
tested('ported','concurrent_model_outcomes_increment_once_each_without_crossing_models','ordered-health:10')
tested('ported','replaced_retired_and_manually_reset_models_ignore_late_results','ordered-health:24 ordered-health:38')
tested('ported','deepai_fails_over_before_output_without_exhausting_transient_failure','deepai-pool:452')
tested('ported','readiness_predicts_auto_refusal_until_the_first_known_model_returns','review-integration:79')
tested('ported','restricted_relays_stay_out_of_incompatible_backup_and_rotation_plans','kilo:191')
tested('ported','dashboard_mcp_probe_is_unsaved_and_calls_use_the_saved_entry','mcp:117')
tested('ported','dashboard_mcp_access_changes_take_effect_without_resetting_server','mcp:89')
tested('ported','messages_preserve_remote_vision_tool_arrays_and_empty_results','qwenwork:122')
tested('ported','dashboard_account_metrics_match_windows_and_persisted_usage_labels','zai-metrics:17')
tested('ported',['refused_online_password_reset_never_publishes_offline_files','offline_password_reset_uses_private_file_and_keeps_unrelated_settings'],'backend-state-regressions:107')
tested('ported','dashboard_pool_pages_and_filters_keep_global_stage_counts','core:577')
tested('ported','pool_settings_and_proxy_actions_reject_invalid_edits_atomically','core:601')
tested('ported','busy_probe_leaves_model_unchecked_and_does_not_dispatch_after_disable','core:633')
const mcpLifecycle='closing_during_mcp_initialization_listing_or_call_retires_only_that_session'
const mcpSaved='dashboard_call_uses_saved_address_and_stops_when_server_is_disabled'
tested('ported',mcpSaved,'mcp-connection:63')
tested('ported',[mcpLifecycle,'blocked_mcp_catalog_is_cancelled_by_new_refresh_address_change_or_disable'],'mcp-connection:87')
tested('ported',[mcpSaved,mcpLifecycle],'mcp-connection:101')
tested('ported','closing_at_final_catalog_reply_prevents_publication','mcp-client-control:30')
tested('ported','stdio_control_preserves_opaque_ping_ids_without_forwarding_params_or_settling_a_call','mcp-client-control:43')
tested('ported',['selected_mcp_proxy_carries_events_and_shutdown_without_direct_replay','forwards_mcp_sessions_without_the_parent_secret','handshake_and_call_both_use_the_pinned_proxy'],'mcp-transport:6')
tested('ported','stale_calls_never_dispatch_and_a_late_stream_failure_cannot_replace_the_reply','mcp-pending:66')
tested('ported','automatic_warp_split_remembers_success_and_obeys_forced_modes','warp-helper:45')
tested('ported','warp_stop_clears_stale_status_only_on_the_managed_tunnel','warp-helper:87')
tested('ported','warp_busy_repair_waits_then_admits_one_missing_slot','network-regressions:197')
const warpCancelled='warp_queued_repair_stops_on_disable_pause_epoch_or_pool_reduction'
tested('ported',warpCancelled,'network-regressions:212')
tested('ported',['warp_live_socket_cannot_hide_three_failed_traces','three_consecutive_misses_request_one_stop_and_only_exit_removes_the_tunnel'],'network-regressions:225')
tested('ported','warp_only_a_good_trace_resets_remote_failures','network-regressions:239')
tested('ported',['warp_stop_cancels_registration_rotation_and_unadmitted_readiness','stopped_setup_cannot_publish_or_clear_a_replacement',warpCancelled],'network-regressions:247 network-regressions:257 network-regressions:269')
tested('ported','socks_cache_hits_extend_idle_age_and_dead_listeners_are_never_reused','network-regressions:299')
tested('ported',['verified_pool_keeps_latency_order_after_reload_and_removal','refused_proxy_batch_finishes_once_and_stopped_generations_cannot_publish'],'proxy-engine:47')
tested('ported',[tlsDisable,tlsRecovery,'missing_certificate_and_failed_disable_leave_only_loopback_recovery'],'security-boundary-regressions:36')
const kiloTest = decisions.get('catalog-reconciliation:43')[1]
const verifiers=JSON.parse(readFileSync('native/fixtures/parity/verifiers.json','utf8'))
const verifiedCounts=new Map(verifiers.map(([fn,,,,count])=>[fn,count]))
// Accept only a complete body made up of verified calls and literal count checks.
// Wrappers that also inspect inputs, side effects or error paths stay partial.
function verifierOnly(c) {
  if(!c.checks.length) return false
  let body=c.body.replace(/^(?:async\s*)?\(\s*\)\s*=>\s*/, '').replace(/\s+/g,'').replace(/^\{(.*)\}$/,'$1')
  for(const name of c.checks) {
    if(!verifiedCounts.has(name)) return false
    const n=verifiedCounts.get(name)
    const direct=body.match(/^expect\((?:await)?(verify\w+)\((?:referenceBridge\(\))?\)\)\.(toBe|toBeGreaterThan)\((\d+)\);?/)
    if(direct && direct[1]===name) {
      if(n===null || !(direct[2]==='toBe'?n===Number(direct[3]):n>Number(direct[3]))) throw Error(c.id)
      body=body.slice(direct[0].length)
    } else if(body===name+'()'||body===name+'();') body=''
    else return false
  }
  return !body
}
const relayTemplates = 'scripts/check-relay-templates.mjs'
if (!readFileSync(relayTemplates,'utf8').trim()) throw Error('Missing relay fixture')
for (const line of [352,361,375]) decisions.set('network-regressions:'+line,['ported',relayTemplates+' (offline Node VM with simulated Bun fetch)'])

const retiredAdapters=new Map([
  ['compatible-page:7','Injected packed UTF-8 start and end offsets in the retired TS decoder. compatible_page::read now parses serde_json values directly.'],
  ['deepai-native-reply:24','Injected zero length returned to the retired JS converter. No JS caller or foreign output buffer remains.'],
  ['provider-messages:23','Invalid DLL frame injected into the retired JS ReadableStream converter. Native cancellation is tested separately.'],
  ['freebuff-native-session:29','Injected invalid DLL delay reply to a removed session adapter. Native session::project bounds queue delays directly.'],
  ['freebuff-native-stream:26','Duplicate slot array injected into the deleted JS DLL reader. Native Events owns its own slot array.'],
  ['freebuff-native-economy:14','The JS adapter filtered DLL inputs and rejected an injected account mutation. No JS account object crosses a DLL boundary.'],
  ['usage-lookup:5','Private /_v2/usage redirect, stale fallback and malformed response handling removed with the parent RPC.'],
  ['usage-lookup:26','Deleted JS caller validated filters, duplicate reply rows and fallback on the private lookup RPC.'],

  ...[9,15,37,51].map(n=>['native-input:'+n,'Private normalization RPC removed. In-process normalization has no URL, reply or JS close listener.']),
  ['network-eligibility:33','Numeric FFI eligibility reply decoder removed with TS adapter.'],
  ['provider-catalog-bridge:27','Injected DLL output buffers and region validation in the removed JS catalog client.'],
  ['zai-native-messages:19','Malformed injected TS bridge reply. The DLL caller was removed.'],
  ['zai-native-request:24','Injected oversized or selector-bearing DLL reply to the retired JS wrapper.']
])
const casesTable = cases.map(c=>{
  let verdict=decisions.get(c.id)
  if(retiredAdapters.has(c.id)) verdict=['obsolete',retiredAdapters.get(c.id)]
  if(c.id==='model-grant-metadata:162') verdict=['obsolete','Removed __captureKeyTestState JS test harness. Rust fixtures allocate isolated KeyGate instances.']
  if (c.params==='kilo' && /^catalog-reconciliation:(22|32|37)$/.test(c.id))
    verdict=[c.id.endsWith(':22')?'partial':'ported',kiloTest]
  if(!verdict && verifierOnly(c)) verdict=['covered','adapter_contracts + check-retired-contracts / '+c.checks.join(', ')]
  if (!verdict && c.checks.length) verdict=['partial','adapter_contracts / '+c.checks.map(f=>f+' ('+bindings.get(f)+')').join(', ')]
  if(!verdict && (/^(?:internal-bridge|test-isolation-regressions|vault-client):/.test(c.id)
      || (c.body.includes('Invalid native') && /^rejects (?:invalid|malformed) native/.test(c.label))))
    verdict=['obsolete','Removed worker, TS test harness or DLL client validation']
  return [c.id,c.params,c.label,c.count,...(verdict??['unverified','']),verdict?'':candidate(c)]
})

// Native replacements cover the observable policies. Worker transport itself was retired.
const called = [...checker.matchAll(/^(?:await )?(verify\w+)\(/gm)].map(m=>m[1])
const required = new Set([...verifiedCounts.keys(),'verifyVaultWriter'])
if (called.length!==required.size || called.some(name=>!required.delete(name)) || required.size)
  throw Error('Retired vault checker and replay manifest differ')
for(const policy of ['verifyOpencodeBridgePolicy','verifyOpencodeIdentityPolicy','verifyOpencodeServerPolicy']){
  if(!bindings.has(policy)||!verifiedCounts.has(policy)) throw Error('Unverified OpenCode policy '+policy)
}
const nativeChecks = new Map([
  ['check-vault-library',['adapter_contracts','vault_writer_preserves_index_across_key_and_revision_failures_then_recovers','snapshot_is_independent_and_never_overwritten','vault_parity']],
  ['opencode-production.fixture',['adapter_contracts','parses_atom_versions_pins_major_and_classifies_gate_errors','harness_prompt_shape_is_locked_against_gate_regressions','refreshes_on_426_gate_error_and_replays_with_updated_ua']],
  ['compatible-loopback.test',['pooled_streams_validate_paths_keep_private_headers_local_and_reject_replay','login_redirect_never_replays_a_deepai_key','compatible_redirect_drops_credentials_and_refuses_chat_replay','compatible_chat_preserves_wire_body_status_and_retry_headers']],
  ['preview-reference.fixture',['preview_agrees_with_inference_on_tools_and_explicit_models','chain_deduplicates_and_preserves_named_order','routing_smoke_selects_retries_resolves_and_reconciles']],
  ['catalog-replies.fixture',['incomplete_catalog_retains_previous_rows_and_invalid_inputs_cannot_publish','compatible_omissions_keep_recent_success_and_revive_absent_models','overlapping_discoveries_and_dashboard_edits_discard_stale_responses','catalog_parity']],
  ['pool-selection.fixture',['paid_models_require_explicit_workbuddy_selection','workbuddy_sync_requires_explicit_paid_models_and_drops_stale_choices']],
  ['verify-pool',['pool_restores_two_loopback_proxies_and_uses_healthy_peer_after_refusal','pool_rotates_deep_ready_peers_and_records_a_model_refusal','model_probe_health_does_not_leak_between_providers']],
  ['check-mcp-program',['supervisor_pipe_environment_and_tree']],
  ['reference/access-smoke',['access_smoke_counts_only_accepted_model_calls']],
  ['reference/token-smoke',['token_smoke_reconciles_budget_rate_cancel_and_invalid_usage',
    'cancelled_stream_debits_partial_text_and_frees_the_unused_hold','a_token_budget_is_reserved_charged_and_saved']],
  ['reference/dispatch-smoke',['dispatch_smoke_tracks_fractional_delays_and_independent_failure_decisions',
    'cancelled_delivery_and_background_catalog_never_open_the_circuit']],
  ['reference/routing-smoke',['routing_smoke_selects_retries_resolves_and_reconciles']],
  ['vault-contract',['vault_writer_preserves_index_across_key_and_revision_failures_then_recovers',
    'snapshot_is_independent_and_never_overwritten','vault_parity']],
  ['vault-reader.fixture',['offline_provider_snapshot']]
])
const extraScripts = {
  'reference/mail-contract':'obsolete / worker-only TypeScript type compatibility'
}
const scriptTable = scripts.map(s=>{
  const id=s.file.slice(8,-3)
  if(nativeChecks.has(id)){
    const checks=nativeChecks.get(id)
    for(const name of checks){
      if([...targets.values()].filter(t=>t.fn===name).length!==1) throw Error('Missing native check '+name)
    }
    return [s.file,s.tests,s.assertions,id==='check-mcp-program'?'compile-only':'ported',checks.join(', ')]
  }
  const ref = id.match(/^(\w+)-reference\.test$/)
  const link = extraScripts[id] || (ref ? (ref[1]==='metrics'?'offline_metrics_parity':ref[1]+'_parity') :
    s.calls.length ? 'adapter_contracts / '+s.calls.map(f=>f+' ('+bindings.get(f)+')').join(', '):'')
  if(!link) throw Error('Unassigned script '+id)
  const matched=verifiers.filter(([,path])=>path==='./'+id)
  if(matched.length && s.calls.length===matched.length && matched.every(([fn])=>s.calls.includes(fn))){
    return [s.file,s.tests,s.assertions,'replayed',matched.map(([fn,,start,end])=>fn+' rows '+start+'-'+end).join(', ')]
  }
  if(ref){
    const fixture=({stream:'streams',input:'inputs'})[ref[1]]??ref[1]
    const path='native/fixtures/parity/'+fixture+'.json'
    JSON.parse(readFileSync(path,'utf8'))
    for(const name of [link,'reference_fixture_dimensions_are_stable']){
      if([...targets.values()].filter(t=>t.fn===name).length!==1) throw Error('Missing fixture check '+name)
    }
    return [s.file,s.tests,s.assertions,'snapshot',link+' / '+path+' / generation and independent assertions require historical review']
  }
  const action = link.startsWith('obsolete') ? 'obsolete':'partial'
  return [s.file,s.tests,s.assertions,action,link]
})
function report(name,header,rows,index) {
  const file='docs/'+name+'.tsv'
  const out=[header,...rows].map(row=>row.map(v=>(String(v).replace(/[\t\r\n]+/g,' ').trim() || '-')).join('\t')).join('\n')+'\n'
  if(process.argv.includes('--write')) writeFileSync(file,out)
  else if(readFileSync(file,'utf8').replaceAll('\r\n','\n')!==out) throw Error('Outdated '+file)
  const counts={}
  for(const row of rows) counts[row[index]]=(counts[row[index]]??0)+1
  console.log(file,rows.length,counts)
}
console.log(new Set(cases.map(c=>c.id)).size,'test declarations,',targets.size,'Rust test locations')
report('RETIRED-CASES',['Source and line','Parameters','Legacy test','Direct assertion sites','Verdict','Evidence','Unverified search hint'],casesTable,4)
report('RETIRED-TOOLS',['File','Test declarations','Direct assertion sites','Verdict','Replacement or remaining gap'],scriptTable,3)
