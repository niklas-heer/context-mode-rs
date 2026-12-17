# Testing

The end-to-end tests start the built program `context-mode-rs` and look only at what an agent or a user could see: its replies,
its files and its processes. They live in `tests-e2e` and use no code of the other crates.

This page says how to run them, which requirement of `docs/behavior.md` each test covers, which cases of the original project have a
counterpart, and what is not tested.

## How to run the tests

```sh
cargo test -p tests-e2e                                   # everything
cargo test -p tests-e2e gp05                              # one group
CMRS_BIN=/path/to/context-mode-rs cargo test -p tests-e2e # another build
```

The tests build the program when it is missing or older than the sources in `crates/`.

Each test has its own temporary home, data directory and git project, so tests run in parallel and never read your real agent
configuration. They start web servers on loopback ports only and contact no other host.

Some tests need a feature of the machine, for example bubblewrap or Node.js in `/usr/bin`. Without it, they print a line that starts
with `SKIP` and gives the reason. Run with `-- --nocapture` to see these lines.

## Important files

| Path | Content |
|---|---|
| `tests-e2e/src/world.rs` | The temporary home and project, with linked worktrees |
| `tests-e2e/src/mcp.rs`, `bridge.rs`, `wire.rs` | Clients for the MCP server and for the bridge of the JavaScript agents |
| `tests-e2e/src/session.rs` | One agent session: events in the agent's own format, and what the agent does with the answer |
| `tests-e2e/src/agents/` | One module per agent with its event and reply format. Correct a wrong format here, not in a test |
| `tests-e2e/src/cli.rs`, `policy.rs` | Command lines and policy edits that the specification leaves open |
| `tests-e2e/hosts/` | Small JavaScript programs that load our extension the way Pi, OMP and OpenCode do |
| `tests-e2e/tests/suite/` | The tests, one file per group |

The comment above a test names the requirements it checks. The tests in `coverage.rs` fail when a requirement has no row below, or
when this page names a test that does not exist. When you add a test, add it to the table.

## Requirements

"And ten more" means one test per agent. An entry in the last column says what the tests leave out or how to read them.

| Requirement | Tests | Notes |
|---|---|---|
| MC-1 | `gp02_tools::every_output_line_is_one_message`, `gp02_tools::broken_input_does_not_stop_the_server`, `gp02_tools::a_message_may_arrive_in_pieces`, `gp02_tools::requests_of_one_server_run_side_by_side`, `gp09_sandbox::a_run_cannot_write_to_the_servers_output` | |
| MC-2 | `gp02_tools::every_protocol_version_gets_the_same_instructions_and_tools`, `gp02_tools::stateless_results_carry_the_new_fields`, `gp02_tools::a_stateless_client_needs_no_discovery`, `gp02_tools::an_unknown_version_is_answered_with_a_known_one` | All four older versions and the stateless one |
| MC-3 | `gp01_install::installs_into_claude_code` and ten more, `gp02_tools::the_tool_list_has_nine_tools_in_order_and_stable_bytes` | |
| MC-4 | `gp02_tools::the_prompt_surface_stays_small` | The calm tone is a matter for a reader |
| MC-5 | `gp02_tools::annotations_say_what_a_tool_may_do` | |
| MC-5b | `gp02_tools::annotations_say_what_a_tool_may_do`, `gp03_routing::our_own_tools_pass_and_destructive_ones_ask` | The `ask` part runs for each agent with hooks |
| MC-5c | `gp02_tools::the_hints_of_runs_follow_the_users_config` | |
| MC-6 | `gp02_tools::unknown_arguments_are_rejected_by_name`, `gp02_tools::wrong_arguments_are_one_line_with_a_code`, `gp02_tools::an_unknown_tool_is_an_error_and_not_the_end` | |
| MC-7 | `gp04_execution::a_cancel_ends_the_whole_tree`, `gp04_execution::a_cancel_stops_only_its_own_call`, `gp04_execution::a_bridge_call_can_be_cancelled_and_ends_with_the_bridge` | |
| MC-8 | `gp02_tools::the_agent_comes_from_the_flag_and_not_from_the_client` | |
| MC-9 | `gp02_tools::a_store_that_cannot_open_is_explained_by_the_doctor`, `gp08_concurrency::a_corrupt_store_is_kept_aside_by_the_fix` | |
| LC-1 | `gp04_execution::the_server_ends_with_its_input`, `gp04_execution::a_server_on_a_terminal_waits` | |
| LC-2 | `gp04_execution::an_idle_server_does_nothing` | Counts read and write calls of the process over 3 s. It does not trace file opens |
| LC-3 | `gp04_execution::nothing_is_spawned_before_the_handshake_and_the_directory_stays` | |
| LC-4 | `gp04_execution::the_server_ends_when_its_parent_is_gone` | Linux only |
| LC-5 | `gp04_execution::the_owner_file_names_the_process_and_goes_with_it`, `gp11_care::an_uninstall_answers_and_then_ends` | The write-ahead log checkpoint is not checked |
| EX-1 | `gp04_execution::every_language_runs_or_names_what_is_missing`, `gp04_execution::a_run_starts_in_the_worktree_of_the_caller`, `gp09_sandbox::morrow_runs_in_process` | A runtime that the machine lacks must give `NO_RUNTIME`. Morrow has its own test |
| EX-2 | `gp04_execution::a_file_is_passed_by_path`, `gp07_identity::a_linked_worktree_is_inside_the_project`, `gp07_identity::containment_compares_path_components` | |
| EX-2b | `gp04_execution::stored_output_can_be_processed_again`, `gp04_execution::a_source_of_another_project_is_not_found` | |
| EX-3 | `gp04_execution::the_first_line_gives_exit_size_and_tier`, `gp04_execution::output_over_the_cap_is_stored_and_can_be_read_back`, `gp04_execution::output_up_to_the_cap_comes_whole`, `gp04_execution::an_intent_brings_the_matching_part` | |
| EX-4 | `gp04_execution::every_output_is_indexed_under_a_telling_label` | |
| EX-5 | `gp04_execution::exit_one_is_an_error_only_with_a_message` | |
| EX-6 | `gp04_execution::a_timeout_ends_the_whole_tree_and_runs_nothing_again`, `gp04_execution::the_maximum_time_is_accepted_and_more_is_not`, `gp04_execution::a_cancel_ends_the_whole_tree`, `gp04_execution::a_bridge_call_can_be_cancelled_and_ends_with_the_bridge`, `gp04_execution::runs_leave_no_temporary_files`, `gp04_execution::a_background_run_has_the_same_timeout_and_ends_with_the_server`, `gp09_sandbox::the_landlock_tier_is_weaker_and_says_so` | |
| EX-7 | `gp04_execution::the_environment_is_an_allowlist`, `gp04_execution::the_user_can_pass_a_variable` | |
| EX-7b | `gp04_execution::every_language_runs_or_names_what_is_missing`, `gp04_execution::programs_of_the_worktree_are_not_on_the_path` | |
| EX-8 | `gp04_execution::a_background_run_is_found_by_its_handle`, `gp04_execution::a_background_run_has_the_same_timeout_and_ends_with_the_server` | |
| EX-9 | `gp04_execution::a_deleted_worktree_is_explained_in_one_line` | |
| EX-10 | `gp04_execution::bytes_that_are_not_text_do_not_break_the_reply` | |
| EX-11 | `gp03_routing::user_rules_also_stop_ctx_execute_and_ctx_batch`, `gp03_routing::unreadable_rules_stop_our_tools_but_not_the_agent` | Claude Code rule format only. The policy part is in `policy` |
| EX-12 | `gp04_execution::changes_are_dropped_and_named`, `gp04_execution::writes_persist_only_when_the_user_allows_it` | |
| EX-13 | `gp04_execution::every_output_is_indexed_under_a_telling_label` | |
| EX-14 | `gp04_execution::a_timeout_ends_the_whole_tree_and_runs_nothing_again`, `gp04_execution::a_cancel_ends_the_whole_tree` | |
| BA-1 | `gp04_execution::a_batch_runs_all_commands_and_lists_them`, `gp04_execution::a_batch_runs_at_most_four_commands_at_a_time`, `gp04_execution::large_batch_outputs_are_stored_in_full` | The 600 s limit of the whole call is not reached by any test |
| BA-2 | `gp04_execution::a_batch_answers_from_its_own_outputs_first` | |
| BA-3 | `gp04_execution::a_batch_runs_all_commands_and_lists_them`, `gp04_execution::a_batch_reply_stays_under_the_cap` | |
| IX-1 | `gp05_search::a_folder_walk_respects_ignore_files`, `gp05_search::a_path_outside_the_project_is_refused`, `gp07_identity::a_linked_worktree_is_inside_the_project`, `gp07_identity::containment_compares_path_components` | |
| IX-2 | `gp05_search::markdown_chunks_keep_code_and_tables_whole`, `gp05_search::large_and_odd_texts_are_indexed` | |
| IX-3 | `gp05_search::json_chunks_carry_their_path` | |
| IX-4 | `gp05_search::a_web_page_becomes_readable_text` | |
| IX-5 | `gp05_search::a_web_page_becomes_readable_text`, `gp05_search::private_addresses_are_refused_at_every_hop`, `gp05_search::a_redirect_does_not_reach_a_host_that_is_not_allowed`, `gp05_search::fetch_failures_are_one_line`, `gp05_search::a_proxy_is_used_and_can_be_bypassed` | Not tested: the 30 s limit, `HTTPS_PROXY`, and names that resolve to a private address. They need a slow test, a TLS server and DNS |
| IX-6 | `gp05_search::a_label_moves_and_a_handle_stays`, `gp05_search::reserved_labels_are_renamed` | The atomic switch is not observed while another process reads |
| IX-7 | `gp05_search::a_label_moves_and_a_handle_stays` | |
| SE-1 | `gp05_search::scopes_and_the_order_of_sessions_and_worktrees` | |
| SE-2 | `gp05_search::scopes_and_the_order_of_sessions_and_worktrees`, `gp05_search::a_title_weighs_more_than_a_body_and_stems_match`, `gp05_search::a_small_question_set_finds_its_answers` | Checks the order, not the fusion formula. The formula belongs to unit tests of `cm-store` |
| SE-3 | `gp05_search::substrings_and_typos_still_find_the_text`, `gp05_search::a_small_question_set_finds_its_answers` | |
| SE-4 | `gp05_search::markdown_chunks_keep_code_and_tables_whole`, `gp05_search::snippets_are_short_centred_and_whole` | |
| SE-5 | `gp05_search::replies_name_sources_and_the_next_call` | |
| SE-6 | `gp05_search::no_hits_say_what_was_searched` | |
| SE-7 | `gp05_search::the_timeline_is_ordered_and_complete`, `gp05_search::the_timeline_includes_the_agents_memory_files`, `gp05_search::the_rules_of_the_user_hold_for_memory_files_behind_links` | |
| SE-8 | `gp05_search::paging_arguments_belong_to_their_order` | |
| SE-9 | `gp05_search::prompts_can_be_searched_alone` | |
| SE-10 | `gp04_execution::output_over_the_cap_is_stored_and_can_be_read_back`, `gp05_search::an_ordered_read_is_byte_exact`, `lifecycle::claude_code_session` and ten more | |
| SE-11 | `gp05_search::words_of_many_scripts_are_found` | |
| SE-12 | `gp05_search::large_and_odd_texts_are_indexed` | Only correctness on large texts. The time is not measured yet, see "Gaps" |
| RE-1 | `gp06_compaction::a_row_of_another_session_or_no_row_is_not_found`, `lifecycle::claude_code_session` and ten more | |
| ST-1 | `gp10_stats::saved_bytes_are_shown_per_scope_tool_and_agent`, `gp10_stats::each_agent_is_counted` | Checks that counts appear and change, not the exact sum, because the table format is open |
| ST-2 | `gp10_stats::stores_of_other_projects_are_not_touched` | |
| ST-3 | `gp10_stats::no_calls_give_an_empty_report`, `gp10_stats::a_repeated_report_counts_once`, `gp10_stats::a_call_counts_for_the_session_that_made_it` | |
| DR-1 | `gp11_care::the_doctor_covers_every_area`, `gp11_care::the_doctor_command_prints_the_table`, `gp11_care::a_missing_registration_has_a_cause_and_a_fix` | |
| DR-2 | `gp11_care::the_doctor_covers_every_area`, `gp11_care::a_missing_registration_has_a_cause_and_a_fix`, `gp11_care::a_moved_binary_is_noticed`, `gp11_care::a_double_registration_is_found`, `gp11_care::a_hook_is_seen_after_it_ran` | One row per area. The journal and double registration have their own tests |
| DR-3 | `gp11_care::an_empty_index_is_a_warning`, `gp11_care::the_reply_of_the_doctor_is_bounded` | The report here fits into one reply. `dr_1_dr_3_doctor_keeps_every_failure_in_a_short_reply` in `cm-mcp` covers a longer one |
| UP-1 | `gp11_care::a_moved_binary_is_noticed`, `gp11_care::an_upgrade_keeps_the_users_values`, `gp11_care::an_upgrade_restores_our_entries_and_leaves_the_rest` | |
| UP-2 | `gp11_care::an_uninstall_answers_and_then_ends`, `gp11_care::an_unknown_mode_is_refused` | |
| PU-1 | `gp11_care::a_source_can_be_purged`, `gp11_care::a_session_can_be_purged`, `gp11_care::a_project_can_be_purged_alone` | `pu1_purged_words_are_gone_from_the_files` in `cm-store` looks at the bytes of the files |
| HK-1 | `gp03_routing::input_that_is_not_an_event_lets_the_agent_continue`, `gp03_routing::a_broken_store_or_config_does_not_break_the_call`, `gp03_routing::input_over_the_limit_is_ignored`, `gp03_routing::a_result_of_one_mebibyte_is_stored_whole` | |
| HK-1b | `gp08_concurrency::a_killed_server_loses_nothing_that_was_answered` | Seen through its results: stored secrets are redacted, and a killed writer leaves whole rows |
| HK-1c | `gp03_routing::unreadable_rules_stop_our_tools_but_not_the_agent` | |
| HK-2 | `gp03_routing::our_own_tools_pass_and_destructive_ones_ask`, `gp03_routing::large_results_of_other_mcp_servers_are_replaced` | |
| HK-3 | `gp03_routing::downloads_to_the_context_are_denied_where_output_cannot_be_replaced`, `gp03_routing::build_tools_are_denied_where_output_cannot_be_replaced`, `gp03_routing::downloads_and_builds_run_where_output_can_be_replaced`, `gp03_routing::printing_a_large_file_whole_is_denied`, `gp03_routing::a_denial_names_calls_the_agent_can_make`, `gp03_routing::large_reads_need_a_range`, `gp03_routing::the_read_limit_is_exact`, `gp03_routing::web_fetches_go_through_the_index`, `gp03_routing::a_user_deny_rule_cannot_be_hidden_behind_shell_syntax`, `gp03_routing::user_rules_cover_reads_and_fetches`, `gp03_routing::user_rules_also_stop_ctx_execute_and_ctx_batch`, `gp03_routing::project_settings_count_too`, `gp03_routing::a_vanished_working_directory_lets_the_call_continue` | User rules are tested in the Claude Code format only |
| HK-4 | `gp03_routing::downloads_to_the_context_are_denied_where_output_cannot_be_replaced`, `gp03_routing::text_about_curl_is_not_a_call_to_curl`, `gp03_routing::a_file_is_found_through_cd_and_absolute_paths`, `gp03_routing::a_user_deny_rule_cannot_be_hidden_behind_shell_syntax` | |
| HK-5 | `gp03_routing::a_user_deny_rule_cannot_be_hidden_behind_shell_syntax` | |
| HK-6 | `gp01_install::the_installed_hook_replaces_a_large_result`, `gp03_routing::a_large_result_is_stored_and_replaced_where_the_agent_allows_it`, `gp03_routing::output_that_claude_code_cut_is_stored_whole`, `gp03_routing::output_that_pi_or_opencode_cut_is_stored_whole`, `gp03_routing::large_results_of_other_mcp_servers_are_replaced`, `gp03_routing::a_replacement_keeps_the_shape_of_the_result`, `gp03_routing::some_results_are_never_replaced`, `gp03_routing::a_skill_behind_a_symlink_stays_whole`, `gp03_routing::the_trigger_is_exact_and_safe_for_wide_characters`, `lifecycle::claude_code_session` and ten more | |
| HK-6b | `the_excerpt_of_a_command_shows_problems_and_the_end` in `cm-hook` | |
| HK-7 | `gp03_routing::a_replacement_that_was_read_back_is_not_tried_again` | Claude Code only |
| HK-8 | `gp03_routing::a_subagent_gets_an_alternative_it_can_call`, `gp03_routing::a_denied_subagent_is_told_what_it_can_do`, `gp03_routing::a_main_thread_with_an_agent_type_is_no_subagent` | Claude Code only, because the other agents report no subagent type that a test can rely on |
| HK-9 | `gp03_routing::every_call_of_a_parallel_batch_is_checked` | |
| HK-10 | `gp06_compaction::only_changes_and_repairs_of_a_subagent_are_in_the_state`, `gp03_routing::an_edit_shows_up_in_the_state_block`, `gp06_compaction::the_sections_have_a_fixed_order`, `gp06_compaction::a_decision_needs_an_answer_or_a_repeated_option`, `gp06_compaction::a_failed_tool_is_an_open_error_on_every_agent`, `gp07_identity::hooks_and_servers_of_every_agent_use_the_same_store`, `lifecycle::claude_code_session` and ten more | |
| HK-10b | `gp06_compaction::a_prompt_written_by_the_agent_is_not_a_request` | |
| HK-11 | `gp03_routing::a_result_of_one_mebibyte_is_stored_whole` | Checks completeness only. The time is not measured yet, see "Gaps" |
| HK-12 | `gp09_sandbox::secrets_are_replaced_before_anything_is_stored`, `gp09_sandbox::ordinary_text_is_not_redacted` | |
| CS-1 | `gp06_compaction::the_same_rows_give_the_same_bytes` | |
| CS-2 | `gp06_compaction::the_sections_have_a_fixed_order`, `lifecycle::claude_code_session` and ten more | |
| CS-3 | `gp06_compaction::an_error_closes_when_the_same_command_succeeds` | |
| CS-4 | `gp06_compaction::ten_thousand_rows_fit_the_budget`, `gp06_compaction::long_rows_become_pointers_that_can_be_followed` | Checks budget, kept rows and repeats. The scores belong to unit tests of `cm-session` |
| CS-5 | `gp06_compaction::long_rows_become_pointers_that_can_be_followed` | |
| CS-6 | `gp05_search::scopes_and_the_order_of_sessions_and_worktrees`, `gp06_compaction::ten_thousand_rows_fit_the_budget`, `gp06_compaction::rows_of_other_sessions_never_appear`, `gp07_identity::a_session_id_is_not_shared_between_projects` | |
| CS-7 | `gp06_compaction::each_compaction_is_answered_once`, `gp06_compaction::nothing_is_added_without_a_compaction`, `gp06_compaction::a_pending_block_belongs_to_its_session`, `gp06_compaction::the_state_can_be_asked_for_on_every_agent`, `lifecycle::claude_code_session` and ten more | All eleven agents |
| CS-8 | `gp06_compaction::recall_does_not_repeat_the_state_block`, `gp06_compaction::nothing_is_added_without_a_compaction`, `gp06_compaction::recall_adds_matching_rows_once_and_within_its_budget`, `lifecycle::claude_code_session` and ten more | |
| CS-9 | `gp06_compaction::injected_text_is_framed_as_data`, `lifecycle::claude_code_session` and ten more | |
| SQ-1 | `gp07_identity::the_store_is_private_to_the_user`, `gp07_identity::the_default_home_is_in_the_users_home` | |
| SQ-2 | `gp07_identity::worktrees_share_a_store_and_other_repositories_do_not`, `gp07_identity::a_link_to_the_project_is_the_project`, `gp07_identity::without_git_the_directory_is_the_project`, `gp07_identity::hooks_and_servers_of_every_agent_use_the_same_store`, `gp07_identity::a_linked_worktree_is_inside_the_project`, `gp07_identity::a_bridge_keeps_sessions_and_projects_apart`, `gp07_identity::a_session_id_is_not_shared_between_projects` | |
| SQ-3 | `gp04_execution::a_run_starts_in_the_worktree_of_the_caller`, `gp05_search::a_path_outside_the_project_is_refused`, `gp07_identity::a_hook_uses_the_directory_of_the_event` | |
| SQ-4 | `gp08_concurrency::four_servers_and_hooks_write_to_one_store`, `gp08_concurrency::a_killed_server_loses_nothing_that_was_answered`, `gp08_concurrency::killed_hooks_leave_the_store_intact` | |
| SQ-5 | `gp08_concurrency::many_first_writers_create_one_store`, `gp08_concurrency::a_store_that_vanished_is_named`, `gp11_care::a_store_from_the_future_is_refused_clearly` | The migration of an older schema is not tested, because there is only one version |
| SQ-6 | `gp08_concurrency::a_corrupt_store_is_kept_aside_by_the_fix` | |
| SQ-7 | `gp08_concurrency::cleanup_removes_only_old_stores_without_an_owner` | Skips with a message when a server start does not clean up, which the specification allows |
| SB-1 | `gp09_sandbox::bubblewrap_runs_have_their_own_namespaces`, `gp09_sandbox::system_directories_are_read_only_and_temporary_files_are_private`, `gp09_sandbox::other_processes_are_invisible`, `gp09_sandbox::a_run_dies_with_a_killed_server`, `gp09_sandbox::a_run_cannot_write_to_the_servers_output` | Skips without bubblewrap |
| SB-2 | `gp04_execution::runs_leave_no_temporary_files`, `gp04_execution::changes_are_dropped_and_named`, `gp09_sandbox::history_is_readable_and_the_worktree_stays_untouched`, `gp09_sandbox::protected_parts_can_neither_be_changed_nor_created`, `gp09_sandbox::the_git_file_of_a_linked_worktree_is_protected`, `gp09_sandbox::changed_files_that_run_elsewhere_are_named` | |
| SB-2b | `gp09_sandbox::protected_parts_can_neither_be_changed_nor_created`, `gp09_sandbox::a_protected_path_that_is_a_link_stops_the_run` | |
| SB-3 | `gp09_sandbox::credentials_and_our_own_data_are_invisible`, `gp09_sandbox::a_project_that_holds_credentials_gets_no_runs`, `gp09_sandbox::sockets_of_the_desktop_and_of_docker_are_unreachable` | |
| SB-4 | `gp09_sandbox::toolchains_in_the_home_can_be_used_and_not_changed` | |
| SB-5 | `gp09_sandbox::there_is_no_network_unless_the_user_allows_it`, `gp09_sandbox::a_failure_without_network_is_explained` | |
| SB-6 | `gp09_sandbox::resource_limits_are_in_place`, `gp09_sandbox::memory_and_processes_are_bounded_by_a_cgroup` | Skips the cgroup part when doctor says that there is none. Wall time is under EX-6, captured output under "Constants" below |
| SB-7 | `gp09_sandbox::dangerous_system_calls_are_refused`, `gp09_sandbox::a_foreign_system_call_abi_is_closed`, `gp09_sandbox::a_run_has_no_privileges_and_three_open_files` | The order of the steps inside the child is not visible from outside |
| SB-7b | `gp04_execution::the_environment_is_an_allowlist`, `gp04_execution::programs_of_the_worktree_are_not_on_the_path`, `gp09_sandbox::a_run_has_no_privileges_and_three_open_files` | |
| SB-8 | `gp09_sandbox::the_landlock_tier_is_weaker_and_says_so`, `gp09_sandbox::a_broken_bubblewrap_never_means_no_sandbox` | The test hides `bwrap` from `PATH`. It skips when the binary finds it elsewhere |
| SB-9 | `gp09_sandbox::a_broken_bubblewrap_never_means_no_sandbox`, `gp09_sandbox::a_project_cannot_change_the_sandbox` | The refusal without any tier is not tested. It needs a kernel without Landlock |
| SB-10 | `gp04_execution::the_first_line_gives_exit_size_and_tier`, `gp09_sandbox::the_landlock_tier_is_weaker_and_says_so`, `gp09_sandbox::the_doctor_and_the_runs_name_the_same_tier`, `gp11_care::the_doctor_command_prints_the_table` | |
| SB-11 | `gp09_sandbox::morrow_runs_in_process` | Accepts three ways to print, because the specification names none |
| PO-1 | `policy::a_policy_cannot_lift_the_users_rules`, `policy::a_policy_can_be_stricter` | The memory and depth limits are not tested one by one. Fuel and traps are |
| PO-2 | `gp03_routing::a_user_deny_rule_cannot_be_hidden_behind_shell_syntax`, `policy::a_policy_cannot_lift_the_users_rules` | |
| PO-3 | `policy::an_edit_counts_only_after_activation`, `policy::a_policy_with_mistakes_does_not_become_active`, `policy::a_repository_cannot_bring_a_policy` | |
| PO-4 | `policy::a_policy_that_fails_falls_back_to_the_default` | |
| PO-5 | `gp09_sandbox::secrets_are_replaced_before_anything_is_stored`, `policy::a_replay_gives_the_same_decisions`, `policy::recordings_are_compared_with_the_program_that_made_them`, `policy::recording_can_be_limited_and_switched_off` | The 16 MiB limit is not tested |
| PO-6 | `policy::a_replay_gives_the_same_decisions`, `policy::impact_lists_exactly_the_decisions_that_change`, `policy::impact_has_its_own_code_for_what_cannot_be_compared` | |
| PO-7 | `policy::one_recording_can_be_looked_at` | |
| PO-8 | `policy::a_rollback_activates_the_version_before` | |
| AG-1 | `gp01_install::the_installed_hook_replaces_a_large_result`, `gp03_routing::a_large_result_is_stored_and_replaced_where_the_agent_allows_it`, `gp03_routing::no_agent_gets_an_effect_it_cannot_express`, `lifecycle::claude_code_session` and ten more | |
| AG-2 | `gp01_install::installs_into_claude_code` and ten more, `gp01_install::copilot_cli_and_vscode_share_one_hook_file` | |
| AG-3 | `gp01_install::installs_into_claude_code` and ten more | |
| AG-3b | `gp01_install::installs_into_claude_code` and ten more, `gp06_compaction::a_failed_tool_is_an_open_error_on_every_agent` | |
| AG-3c | `gp01_install::pi_extension_works_in_a_javascript_host`, `gp01_install::omp_plugin_works_in_a_javascript_host`, `gp01_install::opencode_plugin_works_in_a_javascript_host`, `gp03_routing::a_replacement_keeps_the_shape_of_the_result`, `gp03_routing::events_without_a_message_print_nothing` |  |
| AG-4 | `gp01_install::installs_into_claude_code` and ten more, `gp01_install::pi_extension_works_in_a_javascript_host`, `gp01_install::omp_plugin_works_in_a_javascript_host`, `gp01_install::opencode_plugin_works_in_a_javascript_host`, `gp04_execution::a_bridge_call_can_be_cancelled_and_ends_with_the_bridge`, `gp07_identity::a_bridge_keeps_sessions_and_projects_apart` | The crash and reload part runs in the Pi and OMP hosts, not in the OpenCode host |
| SU-1 | `gp01_install::installs_into_claude_code` and ten more, `gp01_install::dry_run_shows_the_change_and_writes_nothing`, `gp01_install::list_tells_found_agents_from_missing_ones`, `gp01_install::setup_reports_as_json`, `gp01_install::print_shows_every_agents_entry_and_writes_nothing`, `gp01_install::a_failed_write_rolls_everything_back`, `gp01_install::a_read_only_config_directory_changes_nothing`, `gp01_install::all_agents_together_install_and_remove_cleanly` | `--agents`, `--yes`, `--dry-run`, `--json`, `--list`, `--print` and `--remove` |
| SU-2 | `gp01_install::installs_into_claude_code` and ten more, `gp01_install::removal_keeps_later_edits_of_the_user` | |
| SU-3 | `gp01_install::comments_order_and_foreign_entries_survive`, `gp01_install::foreign_hooks_survive_setup_and_removal`, `gp01_install::a_file_that_does_not_parse_is_never_written` | |
| SU-4 | `gp01_install::a_symlinked_config_stays_a_symlink` | The lock against a second `setup` at the same time is not tested |
| SU-5 | `gp01_install::instruction_files_are_never_written` | |
| SU-6 | `gp01_install::setup_without_a_terminal_needs_yes` | |
| SU-9 | `gp01_install::another_data_directory_is_part_of_every_entry` | |
| SU-8 | `gp01_install::codex_hooks_count_as_enabled_and_the_trust_step_is_explained`, `gp01_install::omp_never_touches_pi` | |
| SU-7 | `gp01_install::list_tells_found_agents_from_missing_ones`, `gp01_install::a_missing_agent_is_skipped` | |

Two constants have tests of their own: `CAPTURE_MAX` (`gp04_execution::endless_output_is_stopped_and_kept`) and `OUTPUT_CAP` as the read
limit (`gp03_routing::the_read_limit_is_exact`). The bridge protocol in `docs/bridge.md` is covered by
`gp01_install::the_bridge_names_the_version_it_needs`, `gp01_install::one_bridge_serves_two_projects` and
`gp01_install::the_bridge_lets_unknown_events_continue`.

## Cases of the original project

The original project is `mksglu/context-mode`. This table lists its end-to-end case files to show which behaviours we cover as well. The
descriptions are ours. `docs/provenance.md` explains why no test code was copied.

### GP1-install.e2e.mjs

| Case | Our test, or why there is none |
|---|---|
| Agent comes from the flag without client info | `gp02_tools::the_agent_comes_from_the_flag_and_not_from_the_client` |
| Default timeout of each hook entry; one matcher per tool; Kiro file format | `gp01_install::installs_into_kiro` and the same for the other agents |
| Tool name prefix of each agent | `gp03_routing::a_denial_names_calls_the_agent_can_make` |
| Codex detected through its environment | None. Our agent id always comes from `--agent` |
| Harness smoke test | `coverage::every_agent_can_write_the_events_that_the_suite_needs` |
| Package metadata and bundle imports (5 cases) | None. Node package layout. We ship one binary |
| OpenCode 2 plugin entry point; both exports with registered tools | `gp01_install::opencode_plugin_works_in_a_javascript_host`. The host runs the 1.x export and only checks that the 2.x one exists |
| Pi bridge tries again at the next turn | `gp01_install::pi_extension_works_in_a_javascript_host` |
| Character split between two chunks of bridge output | `gp02_tools::a_message_may_arrive_in_pieces` for our input. The output side in the shim is not forced |
| Cursor on Windows: command without `npx` (3 cases) | None. Cursor is not a supported agent. AG-3 fixes the absolute path of the binary |
| Install guides and README structure (5 cases) | None. Text of their documentation |
| OpenCode client info against the flag (2 cases) | `gp02_tools::the_agent_comes_from_the_flag_and_not_from_the_client` |
| Interpreter path in manifests (2 cases) | None. No interpreter is involved. `gp11_care::a_moved_binary_is_noticed` covers a stale path |
| Uninstall leaves nothing, for each agent | `gp01_install::installs_into_codex` and the same for the other agents, `gp11_care::an_uninstall_answers_and_then_ends` |
| Setup beside a user server that never answers | None. Our setup does not start the servers of other projects |

### GP2-prompt-surface.e2e.mjs

| Case | Our test, or why there is none |
|---|---|
| Same bytes on every request; same text for both protocol generations | `gp02_tools::the_tool_list_has_nine_tools_in_order_and_stable_bytes`, `gp02_tools::every_protocol_version_gets_the_same_instructions_and_tools` |
| Size of descriptions | `gp02_tools::the_prompt_surface_stays_small` |
| Unit of the timeout in the schema | `gp02_tools::schemas_name_exactly_the_specified_arguments` |
| Lint command ends with 0 | None. `mise run check` does this |
| OpenCode: one stable system message (2 cases) | `gp01_install::opencode_plugin_works_in_a_javascript_host` |
| Pi: injected text never has the user role (2 cases) | `gp06_compaction::injected_text_is_framed_as_data` checks the text. The role is set in the shim and is not tested |
| OMP keeps its own system prompt and loads the tools at start | `gp01_install::omp_plugin_works_in_a_javascript_host` |

### GP3-hooks.e2e.mjs

| Case | Our test, or why there is none |
|---|---|
| Timeouts and matchers, foreign MCP tools (3 cases) | `gp01_install::installs_into_codex`, `gp03_routing::our_own_tools_pass_and_destructive_ones_ask` |
| Antigravity stop hook | None. Antigravity is not a supported agent |
| Recorded events per agent replayed (2 cases) | The `lifecycle` tests, with events written from public documentation. We have no recordings of real sessions |
| Kiro start prints once; nothing to say prints nothing | `gp03_routing::events_without_a_message_print_nothing` |
| Pi: timestamp of the injected message | None. Our Pi extension appends to the system prompt |
| Pi: deny rule of the project | None. User rules are tested for Claude Code only. This is a gap |
| Pi: same advice for a large read as elsewhere | `gp03_routing::large_reads_need_a_range` |
| Pi: replacement keeps the metadata | `gp03_routing::a_replacement_keeps_the_shape_of_the_result` for Claude Code, `gp01_install::opencode_plugin_works_in_a_javascript_host` for OpenCode. Not checked for Pi |
| OMP: block, replace, prompt row, compaction (4 cases) | `lifecycle::omp_session`, `gp03_routing::large_reads_need_a_range` |
| OpenCode fetch tool | `gp03_routing::web_fetches_go_through_the_index` |
| Z Code tool names | `lifecycle::zcode_session` |
| Skill behind a link stays whole | `gp03_routing::a_skill_behind_a_symlink_stays_whole` |
| Hook starts nothing and answers at once (2 cases) | None. Time belongs to the benchmark, see "Gaps" |
| Subagents with limited tools (5 cases) | `gp03_routing::a_subagent_gets_an_alternative_it_can_call`, `gp03_routing::a_denied_subagent_is_told_what_it_can_do` |
| Old Node version | None. Node package layout. We ship one binary |

### GP4-execute.e2e.mjs

| Case | Our test, or why there is none |
|---|---|
| Exit 1 of a search without a match; exit 1 with a message (2 cases) | `gp04_execution::exit_one_is_an_error_only_with_a_message` |
| Cuts never split a character (3 cases) | `gp04_execution::bytes_that_are_not_text_do_not_break_the_reply` |
| `NODE_OPTIONS` and preload files do not leak (5 cases) | `gp04_execution::the_environment_is_an_allowlist`. We have no preload file |
| Deleted working directory | `gp04_execution::a_deleted_worktree_is_explained_in_one_line` |
| Cancel ends the whole tree (2 cases); Pi cancels a call | `gp04_execution::a_cancel_ends_the_whole_tree`, `gp04_execution::a_bridge_call_can_be_cancelled_and_ends_with_the_bridge` |
| No search for programs at start | `gp04_execution::nothing_is_spawned_before_the_handshake_and_the_directory_stays` |
| Background run | `gp04_execution::a_background_run_is_found_by_its_handle`, `gp04_execution::a_background_run_has_the_same_timeout_and_ends_with_the_server` |
| Working directory and removal of temporary files | `gp04_execution::a_run_starts_in_the_worktree_of_the_caller`, `gp04_execution::runs_leave_no_temporary_files` |
| Default timeout (2 cases) | `gp04_execution::the_maximum_time_is_accepted_and_more_is_not`. The 600 s default itself is not waited for |
| One timeout for a whole batch | None. The limit is 600 s and the call has no argument for it. This is a gap |
| Windows consoles, paths and shims (5 cases) | None. Windows only. This project has no Windows tier to test yet |
| Python prints UTF-8 | `gp04_execution::every_language_runs_or_names_what_is_missing` |
| First line of the collapsed view in Pi | `gp04_execution::the_first_line_gives_exit_size_and_tier`. The view itself is not tested |

### GP5-index-search.e2e.mjs and GP-SEARCH-heldout.e2e.mjs

| Case | Our test, or why there is none |
|---|---|
| Recall of decisions, error fixes and timeline rows (3 cases); held-out question set | `gp05_search::a_small_question_set_finds_its_answers`, `gp06_compaction::a_decision_needs_an_answer_or_a_repeated_option`, `gp05_search::the_timeline_is_ordered_and_complete`. Our set has 12 questions of our own and no time limit |
| Negative or misplaced paging arguments (3 cases) | `gp05_search::paging_arguments_belong_to_their_order` |
| Cyrillic, accented and other scripts (2 cases) | `gp05_search::words_of_many_scripts_are_found`, `gp05_search::the_timeline_includes_the_agents_memory_files` |
| Failed download in one line | `gp05_search::fetch_failures_are_one_line` |
| Output of a run is indexed | `gp04_execution::every_output_is_indexed_under_a_telling_label` |
| Batch: repeated sections, size limits (3 cases) | `gp04_execution::a_batch_answers_from_its_own_outputs_first`, `gp04_execution::a_batch_reply_stays_under_the_cap`, `gp04_execution::large_batch_outputs_are_stored_in_full` |
| Largest chunk (2 cases) | `gp05_search::large_and_odd_texts_are_indexed`. `CHUNK_MAX` itself is not visible from outside |
| Search schema (2 cases) | `gp02_tools::schemas_name_exactly_the_specified_arguments` |
| Hits shared by several queries | `gp05_search::replies_name_sources_and_the_next_call` |
| Snippet size and borders (2 cases) | `gp05_search::snippets_are_short_centred_and_whole` |
| `**` at depth zero; nested ignore files (2 cases) | `gp05_search::a_folder_walk_respects_ignore_files` |
| Proxy | `gp05_search::a_proxy_is_used_and_can_be_bypassed` |
| Nested code fences, tables without rows (3 cases) | `gp05_search::markdown_chunks_keep_code_and_tables_whole`. HTML tables without rows are not tested |
| Order of sessions and worktrees (2 cases) | `gp05_search::scopes_and_the_order_of_sessions_and_worktrees` |
| Reserved label | `gp05_search::reserved_labels_are_renamed` |
| Timeline with equal rows and session scope | `gp05_search::the_timeline_is_ordered_and_complete`. Equal times cannot be forced from outside |
| OpenCode: language on the row of a call | None. The specification has no such row |

### GP6-journal-resume.e2e.mjs

| Case | Our test, or why there is none |
|---|---|
| An open error fits or is skipped by the budget; order by weight (2 cases) | `gp06_compaction::the_sections_have_a_fixed_order`, `gp06_compaction::ten_thousand_rows_fit_the_budget` |
| No extra summary after a compaction (2 cases) | `gp06_compaction::each_compaction_is_answered_once` |
| Follow a pointer to a long row | `gp06_compaction::long_rows_become_pointers_that_can_be_followed` |
| Blank session id | `gp06_compaction::a_row_of_another_session_or_no_row_is_not_found` |
| Echo of the code of a call | None. The specification has no such setting |
| Wide characters in the state block | `gp06_compaction::long_rows_become_pointers_that_can_be_followed` |
| No hint in the middle of a session; Gemini gets it once (2 cases) | `gp06_compaction::nothing_is_added_without_a_compaction`, `gp06_compaction::a_pending_block_belongs_to_its_session` |
| Decisions: answer, repeated option, prose, own section (4 cases) | `gp06_compaction::a_decision_needs_an_answer_or_a_repeated_option`, `gp06_compaction::the_sections_have_a_fixed_order` |

### GP7-scope.e2e.mjs

| Case | Our test, or why there is none |
|---|---|
| Two worktrees, one store | `gp07_identity::worktrees_share_a_store_and_other_repositories_do_not` |
| VS Code remote workspace folder (2 cases) | None. The specification has no such argument |
| File in the project root | `gp04_execution::a_file_is_passed_by_path` |
| Names that start with dots, links that leave the project | `gp07_identity::containment_compares_path_components`, `gp05_search::a_path_outside_the_project_is_refused` |
| Linked worktree counts as inside | `gp07_identity::a_linked_worktree_is_inside_the_project` for `ctx_execute` and `ctx_index`. `ctx_batch` takes no file |
| Own session first | `gp05_search::scopes_and_the_order_of_sessions_and_worktrees` |
| Pi: one workspace per session | `gp07_identity::a_bridge_keeps_sessions_and_projects_apart` |

### GP8-concurrency.e2e.mjs

| Case | Our test, or why there is none |
|---|---|
| Four writers on one store | `gp08_concurrency::four_servers_and_hooks_write_to_one_store` |
| Cleanup with a live and a dead owner (2 cases) | `gp08_concurrency::cleanup_removes_only_old_stores_without_an_owner` |
| Idle server opens no store | `gp04_execution::an_idle_server_does_nothing`, for 3 s and not 60 s |
| Store removed while in use | `gp08_concurrency::a_store_that_vanished_is_named` |
| Every command of a batch runs | `gp04_execution::a_batch_runs_all_commands_and_lists_them`, `gp04_execution::a_batch_runs_at_most_four_commands_at_a_time` |
| Report leaves other stores untouched | `gp10_stats::stores_of_other_projects_are_not_touched` |

### GP9-lifecycle.e2e.mjs

| Case | Our test, or why there is none |
|---|---|
| End of input, also with a stubborn child (2 cases) | `gp04_execution::the_server_ends_with_its_input` |
| Idle: processor time, processes, stores (4 cases) | `gp04_execution::an_idle_server_does_nothing` |
| Working directory never changes (2 cases) | `gp04_execution::nothing_is_spawned_before_the_handshake_and_the_directory_stays` |
| Parent process gone | `gp04_execution::the_server_ends_when_its_parent_is_gone` |
| Windows: start, client kill, files in use, build time (5 cases) | None. Windows only. This project has no Windows tier to test yet |
| Terminal as input | `gp04_execution::a_server_on_a_terminal_waits` |
| Pi reload leaves nothing behind | `gp01_install::pi_extension_works_in_a_javascript_host` |

### GP10-stats.e2e.mjs

| Case | Our test, or why there is none |
|---|---|
| First call of a session | `gp10_stats::no_calls_give_an_empty_report` |
| Sums per agent and scope | `gp10_stats::each_agent_is_counted`, `gp10_stats::saved_bytes_are_shown_per_scope_tool_and_agent`. The sums are not added up |
| Only bytes, no time | `gp10_stats::saved_bytes_are_shown_per_scope_tool_and_agent` |
| Call counts for its session | `gp10_stats::a_call_counts_for_the_session_that_made_it` |
| Other stores keep their time | `gp10_stats::stores_of_other_projects_are_not_touched` |
| Windows: no slow probes | None. Windows only. This project has no Windows tier to test yet |
| Repeated events count once | `gp10_stats::a_repeated_report_counts_once` |

### GP11-doctor-upgrade.e2e.mjs

| Case | Our test, or why there is none |
|---|---|
| Pi: paths that doctor checks, and a moved configuration directory (3 cases) | `gp11_care::the_doctor_command_prints_the_table` runs doctor for Pi. `PI_CODING_AGENT_DIR` is not in the specification and not tested |
| OMP: own paths in doctor and upgrade (2 cases) | `gp01_install::omp_never_touches_pi` |
| Antigravity hook files | None. Antigravity is not a supported agent |
| Package audit, allowed keys of a bug report (2 cases) | None. Node package layout. We ship one binary |
| Table of doctor; empty index; schema against integrity (3 cases) | `gp11_care::the_doctor_covers_every_area`, `gp11_care::an_empty_index_is_a_warning`, `gp11_care::a_store_from_the_future_is_refused_clearly`, `gp08_concurrency::a_corrupt_store_is_kept_aside_by_the_fix` |
| Hook registered twice | `gp11_care::a_double_registration_is_found` |
| User values survive: timeouts, Codex approvals (2 cases) | `gp11_care::an_upgrade_keeps_the_users_values`, `gp01_install::foreign_hooks_survive_setup_and_removal` |
| Entries of version 1; upgrade from version 1 (2 cases) | None. There is no version 1 of this project. Doctor reports the original next to ours |
| No path of the build machine | `gp11_care::an_upgrade_restores_our_entries_and_leaves_the_rest` |
| Failed write is rolled back | `gp01_install::a_failed_write_rolls_everything_back` |
| Codex: hooks count as enabled without the key (2 cases) | `gp01_install::codex_hooks_count_as_enabled_and_the_trust_step_is_explained` |
| Uninstall ends the server | `gp11_care::an_uninstall_answers_and_then_ends` |
| Pi installed through npm | `gp01_install::list_tells_found_agents_from_missing_ones` for detection in general |

### GP-SETUP-npm-install.e2e.mjs

| Case | Our test, or why there is none |
|---|---|
| Setup of all agents twice, then removal | `gp01_install::all_agents_together_install_and_remove_cleanly` |
| Agent directory without its program | `gp01_install::a_missing_agent_is_skipped`. This exact mix is not tested |
| Program behind a shim of a tool manager | None. Setup uses the path of our binary. A shim of a tool manager is not tested |

### checks/

| Case | Our test, or why there is none |
|---|---|
| case-b-index | `gp03_routing::large_reads_need_a_range` covers the route. The live run with a model has no counterpart |
| checkpoint-latency, hook-budget, hook-phase-profile, setup-hook-overhead | None. Time belongs to the benchmark, see "Gaps" |
| ci-config, gate-layers, release-plan-bump, release-staging-smoke, repo-github-files | None. They test the release process of the original |
| opencode2-native-install | None. It needs the real OpenCode program and the network |
| v1-migration | None. There is no version 1 of this project |
| windows-grandchild-kill, windows-hosts, windows-kill-timing | None. Windows only. This project has no Windows tier to test yet |

## Gaps

These behaviours have no test:

- **Other systems than Linux.** Process checks read `/proc`, and the sandbox tests expect bubblewrap or Landlock.
- **Real agents.** Event formats come from public documentation. No test starts an agent program or a model. Three agents were tried
  by hand with a fake model server on localhost: Claude Code 2.1.351, Codex 0.178.0 and Pi 1.10.0. Setup, our tools, stored results and denials worked
  in all three. The state after a compaction was tried in the first two. Claude Code also ran with a real model
  ([benchmarks.md](benchmarks.md#with-a-real-model)).
- **Claude Code with `--no-session-persistence`.** It keeps long output under another session id than the one it names. So its results over 30 KB
  are stored without the part that it left out, and the agent gets the result of Claude Code instead of ours.
- **User rules of other agents than Claude Code.** Their rule formats need a fixture per agent.
- **Time budgets.** The suite shares its machine with other work, so they belong to a benchmark: `mise run bench -- --check`
  ([benchmarks.md](benchmarks.md)). Nothing runs it automatically.
- **A machine without any sandbox.** It needs a kernel without Landlock.
- **Long limits.** No test waits for the 600 s of a run or a batch, or for the 30 s of a download.
- **Two `setup` runs at the same time.**
- **Rows with equal times in the timeline.** Nothing outside the program can force them.

The notes in the requirement table name smaller ones.

## Open points in the specification

The tests need an answer where the specification gives none. These are the answers they use:

| Question | Answer in the tests |
|---|---|
| Flags of the commands | `hook`, `mcp`, `bridge` and `doctor` take `--agent <id>`. `doctor --fix` repairs |
| Output of `policy init` and `policy impact` | `init <file>` writes or prints the built-in policy. `impact <file> --json` prints the report with the field names of the `Impact` type |
| Session of an MCP server | Tests pass `session` to `ctx_resume`, because the server may not know its session |
| Type of `session` in `ctx_purge` | Read from the tool's schema: a flag or an id |
| One hook file for Copilot CLI and VS Code | One command answers each agent in its own format |
| Recall when the state block already shows a row | The row may be in the block or come with the prompt, but not twice with prompts |
| Place of the schema version | `user_version` in the header of the SQLite file |
| Morrow programs in `ctx_execute` | `main` returns a text, or calls `print` |
| Codex and large results of its own tools | Stored, and not replaced |
| Cleanup of old stores | May happen when any server starts. A start without cleanup is accepted |
