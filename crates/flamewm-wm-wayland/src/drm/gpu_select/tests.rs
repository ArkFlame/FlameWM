use super::*;

const A: u64 = 0x0100;
const B: u64 = 0x0200;
const C: u64 = 0x0300;

fn both(dev: u64) -> GpuFacts {
    GpuFacts {
        dev_id: dev,
        apis: ApiSet {
            vulkan: true,
            gles: true,
            cpu: false,
        },
        software: false,
        integrated: false,
        scanout_outputs: 0,
        dmabuf_export: true,
        dmabuf_import: true,
    }
}

fn gles_only(dev: u64) -> GpuFacts {
    GpuFacts {
        apis: ApiSet {
            vulkan: false,
            gles: true,
            cpu: false,
        },
        ..both(dev)
    }
}

fn with_outputs(dev: u64, count: u32) -> GpuFacts {
    GpuFacts {
        scanout_outputs: count,
        ..both(dev)
    }
}

fn out(connector: u64, card: u64) -> OutputFacts {
    OutputFacts {
        connector,
        card,
        game: false,
    }
}

fn game_out(connector: u64, card: u64) -> OutputFacts {
    OutputFacts {
        connector,
        card,
        game: true,
    }
}

fn input<'a>(gpus: &'a [GpuFacts], outputs: &'a [OutputFacts]) -> SelectionInput<'a> {
    SelectionInput {
        gpus,
        outputs,
        render_override: None,
        api: ApiPreference::Auto,
        compiled: ApiSet::all(),
        allow_cpu: true,
        prefer_discrete: false,
    }
}

fn plan(inp: &SelectionInput<'_>) -> RenderPlan {
    plan_render(inp, &Exclusions::default()).expect("plan should exist")
}

fn route(connector: u64, card: u64, copy: CopyPath) -> OutputRoute {
    OutputRoute {
        connector,
        card,
        copy,
    }
}

// ---- preference parsing -------------------------------------------------

#[test]
fn unset_empty_and_blank_api_env_mean_auto() {
    assert_eq!(parse_api_preference(None), Ok(ApiPreference::Auto));
    assert_eq!(parse_api_preference(Some("")), Ok(ApiPreference::Auto));
    assert_eq!(parse_api_preference(Some("   ")), Ok(ApiPreference::Auto));
    assert_eq!(parse_api_preference(Some("auto")), Ok(ApiPreference::Auto));
}

#[test]
fn api_env_accepts_aliases_case_insensitively() {
    assert_eq!(
        parse_api_preference(Some("VULKAN")),
        Ok(ApiPreference::Force(RenderApi::Vulkan))
    );
    assert_eq!(
        parse_api_preference(Some(" vk ")),
        Ok(ApiPreference::Force(RenderApi::Vulkan))
    );
    assert_eq!(
        parse_api_preference(Some("gles")),
        Ok(ApiPreference::Force(RenderApi::Gles))
    );
    assert_eq!(
        parse_api_preference(Some("EGL")),
        Ok(ApiPreference::Force(RenderApi::Gles))
    );
    assert_eq!(
        parse_api_preference(Some("gl")),
        Ok(ApiPreference::Force(RenderApi::Gles))
    );
    assert_eq!(
        parse_api_preference(Some("cpu")),
        Ok(ApiPreference::Force(RenderApi::Cpu))
    );
    assert_eq!(
        parse_api_preference(Some("Software")),
        Ok(ApiPreference::Force(RenderApi::Cpu))
    );
}

#[test]
fn unknown_api_env_is_reported_with_trimmed_text() {
    assert_eq!(
        parse_api_preference(Some("  bogus ")),
        Err("bogus".to_owned())
    );
}

// ---- api set algebra ----------------------------------------------------

#[test]
fn auto_order_is_vulkan_then_gles_then_cpu() {
    assert_eq!(
        AUTO_ORDER,
        [RenderApi::Vulkan, RenderApi::Gles, RenderApi::Cpu]
    );
}

#[test]
fn first_in_auto_follows_the_order_not_the_set_contents() {
    assert_eq!(ApiSet::all().first_in_auto(), Some(RenderApi::Vulkan));
    assert_eq!(
        ApiSet::only(RenderApi::Gles).first_in_auto(),
        Some(RenderApi::Gles)
    );
    assert_eq!(
        ApiSet::only(RenderApi::Cpu).first_in_auto(),
        Some(RenderApi::Cpu)
    );
    let gles_cpu = ApiSet::only(RenderApi::Gles).intersect(ApiSet::all());
    assert_eq!(gles_cpu.first_in_auto(), Some(RenderApi::Gles));
    assert_eq!(ApiSet::default().first_in_auto(), None);
}

#[test]
fn minus_and_intersect_behave_as_sets() {
    let all = ApiSet::all();
    let no_vk = all.minus(ApiSet::only(RenderApi::Vulkan));
    assert!(!no_vk.contains(RenderApi::Vulkan));
    assert!(no_vk.contains(RenderApi::Gles));
    assert!(no_vk.contains(RenderApi::Cpu));
    assert_eq!(
        no_vk.intersect(ApiSet::only(RenderApi::Vulkan)),
        ApiSet::default()
    );
    assert!(ApiSet::default().is_empty());
    assert!(!ApiSet::only(RenderApi::Cpu).is_empty());
}

// ---- primary card -------------------------------------------------------

#[test]
fn single_card_with_its_output_renders_in_place() {
    let gpus = [with_outputs(A, 1)];
    let outs = [out(1, A)];
    let p = plan(&input(&gpus, &outs));
    assert_eq!(p.render, A);
    assert_eq!(p.api, RenderApi::Vulkan);
    assert_eq!(p.reason, PlanReason::MostOutputs);
    assert_eq!(p.note, ApiNote::Auto);
    assert_eq!(p.routes, vec![route(1, A, CopyPath::InPlace)]);
    assert!(!p.needs_copy());
    assert_eq!(p.cpu_copies(), 0);
}

#[test]
fn single_gles_only_card_uses_gles() {
    let gpus = [GpuFacts {
        scanout_outputs: 1,
        ..gles_only(A)
    }];
    let outs = [out(1, A)];
    assert_eq!(plan(&input(&gpus, &outs)).api, RenderApi::Gles);
}

#[test]
fn build_without_vulkan_picks_gles_even_when_card_has_vulkan() {
    let gpus = [with_outputs(A, 1)];
    let outs = [out(1, A)];
    let mut inp = input(&gpus, &outs);
    inp.compiled = ApiSet {
        vulkan: false,
        gles: true,
        cpu: true,
    };
    assert_eq!(plan(&inp).api, RenderApi::Gles);
}

#[test]
fn override_to_another_capable_card_routes_by_dmabuf() {
    let gpus = [with_outputs(A, 1), with_outputs(B, 0)];
    let outs = [out(1, A)];
    let mut inp = input(&gpus, &outs);
    inp.render_override = Some(B);
    let p = plan(&inp);
    assert_eq!(p.render, B);
    assert_eq!(p.reason, PlanReason::Override);
    assert_eq!(p.routes, vec![route(1, A, CopyPath::DmaBuf)]);
    assert_eq!(p.cpu_copies(), 0);
    assert!(p.needs_copy());
}

#[test]
fn override_naming_the_output_card_is_in_place() {
    let gpus = [with_outputs(A, 1), with_outputs(B, 0)];
    let outs = [out(1, A)];
    let mut inp = input(&gpus, &outs);
    inp.render_override = Some(A);
    let p = plan(&inp);
    assert_eq!(p.render, A);
    assert_eq!(p.reason, PlanReason::Override);
    assert!(!p.needs_copy());
}

#[test]
fn override_to_unknown_card_is_ignored() {
    let gpus = [with_outputs(A, 1)];
    let outs = [out(1, A)];
    let mut inp = input(&gpus, &outs);
    inp.render_override = Some(0xdead);
    let p = plan(&inp);
    assert_eq!(p.render, A);
    assert_eq!(p.reason, PlanReason::MostOutputs);
}

#[test]
fn override_to_software_card_is_ignored() {
    let gpus = [
        with_outputs(A, 1),
        GpuFacts {
            software: true,
            ..both(B)
        },
    ];
    let outs = [out(1, A)];
    let mut inp = input(&gpus, &outs);
    inp.render_override = Some(B);
    let p = plan(&inp);
    assert_eq!(p.render, A);
    assert_eq!(p.reason, PlanReason::MostOutputs);
}

#[test]
fn game_output_card_beats_card_with_more_outputs() {
    let gpus = [with_outputs(A, 2), with_outputs(B, 1)];
    let outs = [out(1, A), out(2, A), game_out(3, B)];
    let p = plan(&input(&gpus, &outs));
    assert_eq!(p.render, B);
    assert_eq!(p.reason, PlanReason::GameOutput);
    assert_eq!(
        p.routes,
        vec![
            route(1, A, CopyPath::DmaBuf),
            route(2, A, CopyPath::DmaBuf),
            route(3, B, CopyPath::InPlace),
        ]
    );
}

#[test]
fn game_card_that_cannot_render_falls_back_to_most_outputs() {
    let gpus = [
        GpuFacts {
            apis: ApiSet::default(),
            ..with_outputs(B, 1)
        },
        with_outputs(A, 2),
    ];
    let outs = [game_out(1, B), out(2, A), out(3, A)];
    let p = plan(&input(&gpus, &outs));
    assert_eq!(p.render, A);
    assert_eq!(p.reason, PlanReason::MostOutputs);
    assert_eq!(p.routes[0], route(1, B, CopyPath::DmaBuf));
}

#[test]
fn most_outputs_wins_without_a_game() {
    let gpus = [with_outputs(A, 1), with_outputs(B, 2)];
    let outs = [out(1, A), out(2, B), out(3, B)];
    let p = plan(&input(&gpus, &outs));
    assert_eq!(p.render, B);
    assert_eq!(p.reason, PlanReason::MostOutputs);
}

#[test]
fn discrete_card_beats_integrated_on_output_tie() {
    let gpus = [
        GpuFacts {
            integrated: true,
            ..with_outputs(A, 1)
        },
        with_outputs(B, 1),
    ];
    let outs = [out(1, A), out(2, B)];
    assert_eq!(plan(&input(&gpus, &outs)).render, B);
    // Discrete already wins the tie in the plain pick, so the flag must not change it.
    let p_on = plan(&with_prefer_discrete(input(&gpus, &outs)));
    assert_eq!(p_on.render, B);
    assert_eq!(p_on.reason, PlanReason::MostOutputs);
}

#[test]
fn lowest_dev_id_breaks_a_full_tie() {
    let gpus = [with_outputs(B, 1), with_outputs(A, 1)];
    let outs = [out(1, B), out(2, A)];
    assert_eq!(plan(&input(&gpus, &outs)).render, A);
}

#[test]
fn dedicated_card_renders_when_output_card_cannot() {
    let gpus = [
        GpuFacts {
            apis: ApiSet::default(),
            ..with_outputs(A, 1)
        },
        both(B),
    ];
    let outs = [out(1, A)];
    let p = plan(&input(&gpus, &outs));
    assert_eq!(p.render, B);
    assert_eq!(p.reason, PlanReason::Dedicated);
    assert_eq!(p.routes, vec![route(1, A, CopyPath::DmaBuf)]);
}

#[test]
fn software_output_card_yields_to_a_capable_card() {
    let gpus = [
        GpuFacts {
            software: true,
            ..gles_only(A)
        },
        both(B),
    ];
    let outs = [out(1, A)];
    let p = plan(&input(&gpus, &outs));
    assert_eq!(p.render, B);
    assert_eq!(p.api, RenderApi::Vulkan);
}

#[test]
fn all_software_cards_use_cpu_on_the_output_card() {
    let gpus = [
        GpuFacts {
            software: true,
            ..with_outputs(A, 1)
        },
        GpuFacts {
            software: true,
            ..both(B)
        },
    ];
    let outs = [out(1, A), out(2, B)];
    let p = plan(&input(&gpus, &outs));
    assert_eq!(p.render, A);
    assert_eq!(p.api, RenderApi::Cpu);
    assert_eq!(p.reason, PlanReason::CpuFallback);
    assert_eq!(p.note, ApiNote::Auto);
    assert_eq!(
        p.routes,
        vec![
            route(1, A, CopyPath::InPlace),
            route(2, B, CopyPath::CpuUpload)
        ]
    );
    assert_eq!(p.cpu_copies(), 1);
}

#[test]
fn no_capable_card_and_no_cpu_is_an_error() {
    let gpus = [GpuFacts {
        apis: ApiSet::default(),
        ..with_outputs(A, 1)
    }];
    let outs = [out(1, A)];
    let mut inp = input(&gpus, &outs);
    inp.compiled = ApiSet {
        vulkan: true,
        gles: true,
        cpu: false,
    };
    assert_eq!(
        plan_render(&inp, &Exclusions::default()),
        Err(PlanError::NoRenderPath)
    );
}

#[test]
fn cpu_disallowed_with_only_software_cards_is_an_error() {
    let gpus = [GpuFacts {
        software: true,
        ..with_outputs(A, 1)
    }];
    let outs = [out(1, A)];
    let mut inp = input(&gpus, &outs);
    inp.allow_cpu = false;
    assert_eq!(
        plan_render(&inp, &Exclusions::default()),
        Err(PlanError::NoRenderPath)
    );
}

#[test]
fn cpu_not_compiled_with_only_software_cards_is_an_error() {
    let gpus = [GpuFacts {
        software: true,
        ..with_outputs(A, 1)
    }];
    let outs = [out(1, A)];
    let mut inp = input(&gpus, &outs);
    inp.compiled = ApiSet {
        vulkan: true,
        gles: true,
        cpu: false,
    };
    assert_eq!(
        plan_render(&inp, &Exclusions::default()),
        Err(PlanError::NoRenderPath)
    );
}

#[test]
fn no_outputs_is_an_error_even_with_capable_cards() {
    let gpus = [with_outputs(A, 0), both(B)];
    let outs: [OutputFacts; 0] = [];
    assert_eq!(
        plan_render(&input(&gpus, &outs), &Exclusions::default()),
        Err(PlanError::NoOutputs)
    );
}

// ---- api selection ------------------------------------------------------

#[test]
fn forced_gles_on_a_vulkan_card_is_forced() {
    let gpus = [with_outputs(A, 1)];
    let outs = [out(1, A)];
    let mut inp = input(&gpus, &outs);
    inp.api = ApiPreference::Force(RenderApi::Gles);
    let p = plan(&inp);
    assert_eq!(p.api, RenderApi::Gles);
    assert_eq!(p.note, ApiNote::Forced);
}

#[test]
fn forced_vulkan_on_gles_card_falls_back_with_note() {
    let gpus = [GpuFacts {
        scanout_outputs: 1,
        ..gles_only(A)
    }];
    let outs = [out(1, A)];
    let mut inp = input(&gpus, &outs);
    inp.api = ApiPreference::Force(RenderApi::Vulkan);
    let p = plan(&inp);
    assert_eq!(p.api, RenderApi::Gles);
    assert_eq!(p.note, ApiNote::ForcedUnavailable);
}

#[test]
fn forced_vulkan_not_compiled_falls_back_with_note() {
    let gpus = [with_outputs(A, 1)];
    let outs = [out(1, A)];
    let mut inp = input(&gpus, &outs);
    inp.api = ApiPreference::Force(RenderApi::Vulkan);
    inp.compiled = ApiSet {
        vulkan: false,
        gles: true,
        cpu: true,
    };
    let p = plan(&inp);
    assert_eq!(p.api, RenderApi::Gles);
    assert_eq!(p.note, ApiNote::ForcedUnavailable);
}

#[test]
fn forced_cpu_renders_on_output_card_when_allowed() {
    let gpus = [with_outputs(A, 1), with_outputs(B, 0)];
    let outs = [out(1, A)];
    let mut inp = input(&gpus, &outs);
    inp.api = ApiPreference::Force(RenderApi::Cpu);
    let p = plan(&inp);
    assert_eq!(p.render, A);
    assert_eq!(p.api, RenderApi::Cpu);
    assert_eq!(p.note, ApiNote::Forced);
    assert_eq!(p.reason, PlanReason::CpuFallback);
    assert_eq!(p.routes, vec![route(1, A, CopyPath::InPlace)]);
}

#[test]
fn forced_cpu_disallowed_keeps_gpu_with_note() {
    let gpus = [with_outputs(A, 1)];
    let outs = [out(1, A)];
    let mut inp = input(&gpus, &outs);
    inp.api = ApiPreference::Force(RenderApi::Cpu);
    inp.allow_cpu = false;
    let p = plan(&inp);
    assert_eq!(p.render, A);
    assert_eq!(p.api, RenderApi::Vulkan);
    assert_eq!(p.note, ApiNote::ForcedUnavailable);
}

#[test]
fn forced_cpu_routes_other_cards_by_cpu_upload() {
    let gpus = [with_outputs(A, 1), with_outputs(B, 1)];
    let outs = [out(1, A), out(2, B)];
    let mut inp = input(&gpus, &outs);
    inp.api = ApiPreference::Force(RenderApi::Cpu);
    let p = plan(&inp);
    assert_eq!(
        p.routes,
        vec![
            route(1, A, CopyPath::InPlace),
            route(2, B, CopyPath::CpuUpload)
        ]
    );
    assert_eq!(p.cpu_copies(), 1);
}

// ---- routing ------------------------------------------------------------

#[test]
fn missing_export_on_render_card_forces_cpu_upload() {
    let gpus = [
        GpuFacts {
            dmabuf_export: false,
            ..with_outputs(A, 1)
        },
        with_outputs(B, 0),
    ];
    let outs = [out(1, B)];
    let mut inp = input(&gpus, &outs);
    inp.render_override = Some(A);
    let p = plan(&inp);
    assert_eq!(p.render, A);
    assert_eq!(p.routes, vec![route(1, B, CopyPath::CpuUpload)]);
}

#[test]
fn missing_import_on_destination_forces_cpu_upload() {
    let gpus = [
        with_outputs(A, 1),
        GpuFacts {
            dmabuf_import: false,
            ..with_outputs(B, 1)
        },
    ];
    let outs = [out(1, A), out(2, B)];
    let mut inp = input(&gpus, &outs);
    inp.render_override = Some(A);
    let p = plan(&inp);
    assert_eq!(
        p.routes,
        vec![
            route(1, A, CopyPath::InPlace),
            route(2, B, CopyPath::CpuUpload)
        ]
    );
}

#[test]
fn output_card_absent_from_gpu_list_is_cpu_upload() {
    let gpus = [with_outputs(A, 1)];
    let outs = [out(1, A), out(2, C)];
    let mut inp = input(&gpus, &outs);
    inp.render_override = Some(A);
    let p = plan(&inp);
    assert_eq!(
        p.routes,
        vec![
            route(1, A, CopyPath::InPlace),
            route(2, C, CopyPath::CpuUpload)
        ]
    );
}

#[test]
fn three_outputs_on_two_cards_copy_only_the_remote_one() {
    let gpus = [with_outputs(A, 2), with_outputs(B, 1)];
    let outs = [out(1, A), out(2, A), out(3, B)];
    let p = plan(&input(&gpus, &outs));
    assert_eq!(p.render, A);
    assert_eq!(
        p.routes,
        vec![
            route(1, A, CopyPath::InPlace),
            route(2, A, CopyPath::InPlace),
            route(3, B, CopyPath::DmaBuf),
        ]
    );
    assert_eq!(p.cpu_copies(), 0);
    assert!(p.needs_copy());
}

#[test]
fn single_card_never_copies() {
    let gpus = [with_outputs(A, 3)];
    let outs = [out(1, A), out(2, A), out(3, A)];
    let p = plan(&input(&gpus, &outs));
    assert!(!p.needs_copy());
    assert_eq!(p.cpu_copies(), 0);
}

// ---- recovery and fallback ladder ---------------------------------------

#[test]
fn api_failure_steps_to_the_next_api_on_the_same_card() {
    let gpus = [with_outputs(A, 1)];
    let outs = [out(1, A)];
    let inp = input(&gpus, &outs);
    let mut excluded = Exclusions::default();
    let mut p = plan(&inp);
    assert_eq!(p.api, RenderApi::Vulkan);
    recover(
        &inp,
        &mut excluded,
        &mut p,
        Failure::Api {
            card: A,
            api: RenderApi::Vulkan,
        },
    )
    .expect("recover");
    assert_eq!(p.render, A);
    assert_eq!(p.api, RenderApi::Gles);
    assert_eq!(excluded.failed_apis, vec![(A, RenderApi::Vulkan)]);
}

#[test]
fn both_apis_failing_moves_to_the_next_card() {
    let gpus = [with_outputs(A, 1), with_outputs(B, 0)];
    let outs = [out(1, A)];
    let inp = input(&gpus, &outs);
    let mut excluded = Exclusions::default();
    let mut p = plan(&inp);
    for api in [RenderApi::Vulkan, RenderApi::Gles] {
        recover(&inp, &mut excluded, &mut p, Failure::Api { card: A, api }).expect("recover");
    }
    assert_eq!(p.render, B);
    assert_eq!(p.reason, PlanReason::Dedicated);
    assert_eq!(p.routes, vec![route(1, A, CopyPath::DmaBuf)]);
}

#[test]
fn card_failure_moves_the_frame_to_another_card() {
    let gpus = [with_outputs(A, 1), with_outputs(B, 0)];
    let outs = [out(1, A)];
    let inp = input(&gpus, &outs);
    let mut excluded = Exclusions::default();
    let mut p = plan(&inp);
    assert_eq!(p.render, A);
    recover(&inp, &mut excluded, &mut p, Failure::Card(A)).expect("recover");
    assert_eq!(p.render, B);
    assert_eq!(excluded.failed_gpus, vec![A]);
}

#[test]
fn game_card_failure_falls_through_to_most_outputs() {
    let gpus = [with_outputs(A, 1), with_outputs(B, 2)];
    let outs = [game_out(1, A), out(2, B), out(3, B)];
    let inp = input(&gpus, &outs);
    let mut excluded = Exclusions::default();
    let mut p = plan(&inp);
    assert_eq!(p.reason, PlanReason::GameOutput);
    recover(&inp, &mut excluded, &mut p, Failure::Card(A)).expect("recover");
    assert_eq!(p.render, B);
    assert_eq!(p.reason, PlanReason::MostOutputs);
}

#[test]
fn cpu_failure_with_no_gpu_is_a_terminal_error() {
    let gpus = [GpuFacts {
        software: true,
        ..with_outputs(A, 1)
    }];
    let outs = [out(1, A)];
    let inp = input(&gpus, &outs);
    let mut excluded = Exclusions::default();
    let mut p = plan(&inp);
    assert_eq!(p.api, RenderApi::Cpu);
    let before = p.clone();
    let result = recover(
        &inp,
        &mut excluded,
        &mut p,
        Failure::Api {
            card: A,
            api: RenderApi::Cpu,
        },
    );
    assert_eq!(result, Err(PlanError::NoRenderPath));
    assert_eq!(p, before, "plan is left as it was when re-planning fails");
    assert!(excluded.cpu_failed);
}

#[test]
fn cpu_failure_with_a_gpu_still_available_uses_the_gpu() {
    let gpus = [with_outputs(A, 1)];
    let outs = [out(1, A)];
    let mut inp = input(&gpus, &outs);
    inp.api = ApiPreference::Force(RenderApi::Cpu);
    let mut excluded = Exclusions::default();
    let mut p = plan(&inp);
    assert_eq!(p.api, RenderApi::Cpu);
    recover(
        &inp,
        &mut excluded,
        &mut p,
        Failure::Api {
            card: A,
            api: RenderApi::Cpu,
        },
    )
    .expect("recover");
    assert_eq!(p.api, RenderApi::Vulkan);
    assert_eq!(p.note, ApiNote::ForcedUnavailable);
}

#[test]
fn dmabuf_copy_failure_downgrades_only_that_route() {
    let gpus = [with_outputs(A, 2), with_outputs(B, 1)];
    let outs = [out(1, A), out(2, A), out(3, B)];
    let inp = input(&gpus, &outs);
    let mut excluded = Exclusions::default();
    let mut p = plan(&inp);
    recover(
        &inp,
        &mut excluded,
        &mut p,
        Failure::DmaBufCopy { connector: 3 },
    )
    .expect("recover");
    assert_eq!(p.render, A);
    assert_eq!(p.api, RenderApi::Vulkan);
    assert_eq!(
        p.routes,
        vec![
            route(1, A, CopyPath::InPlace),
            route(2, A, CopyPath::InPlace),
            route(3, B, CopyPath::CpuUpload),
        ]
    );
    assert_eq!(excluded, Exclusions::default());
}

#[test]
fn downgrading_an_in_place_or_unknown_route_changes_nothing() {
    let gpus = [with_outputs(A, 1)];
    let outs = [out(1, A)];
    let inp = input(&gpus, &outs);
    let mut p = plan(&inp);
    let before = p.clone();
    assert!(!p.downgrade_route(1));
    assert!(!p.downgrade_route(99));
    assert_eq!(p, before);
}

#[test]
fn recorded_failure_persists_into_a_forced_replan() {
    let gpus = [with_outputs(A, 1)];
    let outs = [out(1, A)];
    let mut inp = input(&gpus, &outs);
    let mut excluded = Exclusions::default();
    excluded.failed_apis.push((A, RenderApi::Vulkan));
    inp.api = ApiPreference::Force(RenderApi::Vulkan);
    let p = plan_render(&inp, &excluded).expect("plan");
    assert_eq!(p.api, RenderApi::Gles);
    assert_eq!(p.note, ApiNote::ForcedUnavailable);
}

#[test]
fn hotplug_removing_the_override_card_replans_locally() {
    let outs = [out(1, A)];
    let with_b = [with_outputs(A, 1), with_outputs(B, 0)];
    let mut inp = input(&with_b, &outs);
    inp.render_override = Some(B);
    assert_eq!(plan(&inp).render, B);

    let without_b = [with_outputs(A, 1)];
    let mut inp = input(&without_b, &outs);
    inp.render_override = Some(B);
    let p = plan(&inp);
    assert_eq!(p.render, A);
    assert_eq!(p.reason, PlanReason::MostOutputs);
    assert!(!p.needs_copy());
}

#[test]
fn planning_is_deterministic() {
    let gpus = [with_outputs(B, 1), with_outputs(A, 1), both(C)];
    let outs = [out(1, B), out(2, A)];
    let inp = input(&gpus, &outs);
    assert_eq!(plan(&inp), plan(&inp));
}

fn integrated_gpu(dev: u64, count: u32) -> GpuFacts {
    GpuFacts {
        integrated: true,
        ..with_outputs(dev, count)
    }
}

#[test]
fn cpu_upload_cost_line_is_w_times_h_times_four_at_4k() {
    let line = cpu_upload_cost_line(0x100, 0x200, 3840, 2160);
    assert_eq!(
        line,
        "gpu route cpu_upload render=0x100 dest=0x200 est_bytes_per_frame=w*h*4 at 3840x2160 = 33177600"
    );
}

#[test]
fn game_on_igpu_stays_on_igpu_without_a_copy() {
    let gpus = [integrated_gpu(A, 1), both(B)];
    let outs = [game_out(1, A)];
    let p = plan(&input(&gpus, &outs));
    assert_eq!(p.render, A);
    assert_eq!(p.reason, PlanReason::GameOutput);
    assert_eq!(p.routes, vec![route(1, A, CopyPath::InPlace)]);
}

#[test]
fn game_on_dgpu_renders_on_dgpu_and_copies_the_igpu_panel() {
    let gpus = [integrated_gpu(A, 1), both(B)];
    let outs = [out(1, A), game_out(2, B)];
    let p = plan(&input(&gpus, &outs));
    assert_eq!(p.render, B);
    assert_eq!(p.reason, PlanReason::GameOutput);
    assert_eq!(
        p.routes,
        vec![
            route(1, A, CopyPath::DmaBuf),
            route(2, B, CopyPath::InPlace)
        ]
    );
}

fn with_prefer_discrete(inp: SelectionInput<'_>) -> SelectionInput<'_> {
    SelectionInput {
        prefer_discrete: true,
        ..inp
    }
}

/// Flag off (default): the iGPU keeps the panel and renders in place, as before the opt-in.
#[test]
fn hybrid_without_a_game_flag_off_keeps_the_igpu_pick() {
    let gpus = [integrated_gpu(A, 1), both(B)];
    let outs = [out(1, A)];
    let p = plan(&input(&gpus, &outs));
    assert_eq!(p.render, A);
    assert_eq!(p.reason, PlanReason::MostOutputs);
    assert_eq!(p.routes, vec![route(1, A, CopyPath::InPlace)]);
}

/// Flag on (`FLAMEWM_GPU_PREFER_DISCRETE=1`): the dGPU renders and the iGPU panel gets a copy.
#[test]
fn hybrid_without_a_game_flag_on_renders_on_the_dgpu() {
    let gpus = [integrated_gpu(A, 1), both(B)];
    let outs = [out(1, A)];
    let p = plan(&with_prefer_discrete(input(&gpus, &outs)));
    assert_eq!(p.render, B);
    assert_eq!(p.reason, PlanReason::DiscreteOverIntegrated);
    assert_eq!(p.routes, vec![route(1, A, CopyPath::DmaBuf)]);
}

#[test]
fn single_igpu_keeps_the_igpu_render() {
    let gpus = [integrated_gpu(A, 1)];
    let outs = [out(1, A)];
    let p = plan(&input(&gpus, &outs));
    assert_eq!(p.render, A);
    assert_eq!(p.reason, PlanReason::MostOutputs);
    assert_eq!(p.routes, vec![route(1, A, CopyPath::InPlace)]);
    // No discrete card to yield to: the flag changes nothing.
    let p_on = plan(&with_prefer_discrete(input(&gpus, &outs)));
    assert_eq!(p_on, p);
}

/// Probe failure leaves `integrated` false everywhere: the old discrete-safe plan is unchanged.
#[test]
fn unprobed_hybrid_keeps_the_most_outputs_pick() {
    let gpus = [with_outputs(A, 1), both(B)];
    let outs = [out(1, A)];
    let p = plan(&input(&gpus, &outs));
    assert_eq!(p.render, A);
    assert_eq!(p.reason, PlanReason::MostOutputs);
    let p_on = plan(&with_prefer_discrete(input(&gpus, &outs)));
    assert_eq!(p_on, p);
}

#[test]
fn exact_plan_for_a_realistic_hybrid_laptop() {
    // iGPU drives the panel, dGPU is discrete and idle, game is on the panel.
    let gpus = [
        GpuFacts {
            integrated: true,
            ..with_outputs(A, 1)
        },
        both(B),
    ];
    let outs = [game_out(1, A)];
    let p = plan(&input(&gpus, &outs));
    assert_eq!(
        p,
        RenderPlan {
            render: A,
            api: RenderApi::Vulkan,
            reason: PlanReason::GameOutput,
            note: ApiNote::Auto,
            routes: vec![route(1, A, CopyPath::InPlace)],
        }
    );
}

#[test]
fn exact_plan_for_a_hybrid_with_override_to_dgpu() {
    let gpus = [
        GpuFacts {
            integrated: true,
            ..with_outputs(A, 1)
        },
        both(B),
    ];
    let outs = [game_out(1, A)];
    let mut inp = input(&gpus, &outs);
    inp.render_override = Some(B);
    let p = plan(&inp);
    assert_eq!(
        p,
        RenderPlan {
            render: B,
            api: RenderApi::Vulkan,
            reason: PlanReason::Override,
            note: ApiNote::Auto,
            routes: vec![route(1, A, CopyPath::DmaBuf)],
        }
    );
}

// ---- desktop fixture (dGPU drives every output) ---------------------------

#[test]
fn desktop_dgpu_display_stays_in_place_flag_off() {
    let gpus = [with_outputs(A, 2)];
    let outs = [out(1, A), out(2, A)];
    let p = plan(&input(&gpus, &outs));
    assert_eq!(p.render, A);
    assert!(!p.needs_copy());
    assert_eq!(
        p.routes,
        vec![
            route(1, A, CopyPath::InPlace),
            route(2, A, CopyPath::InPlace)
        ]
    );
}

#[test]
fn desktop_dgpu_display_stays_in_place_flag_on() {
    let gpus = [with_outputs(A, 2)];
    let outs = [out(1, A), out(2, A)];
    let p = plan(&with_prefer_discrete(input(&gpus, &outs)));
    assert_eq!(p.render, A);
    assert!(!p.needs_copy());
}

#[test]
fn desktop_dgpu_with_idle_igpu_ignores_flag() {
    // The flag only moves a render off an integrated pick. A dGPU that drives the outputs wins
    // the pick outright, so turning the flag on must not add a copy on the desktop.
    let gpus = [with_outputs(A, 2), integrated_gpu(B, 0)];
    let outs = [out(1, A), out(2, A)];
    let off = plan(&input(&gpus, &outs));
    let on = plan(&with_prefer_discrete(input(&gpus, &outs)));
    assert_eq!(off.render, A);
    assert_eq!(on, off);
    assert!(!on.needs_copy());
}

// ---- downgrade bounds -----------------------------------------------------

#[test]
fn downgrade_route_is_monotonic_and_bounded() {
    let gpus = [with_outputs(A, 2), with_outputs(B, 1)];
    let outs = [out(1, A), out(2, A), out(3, B)];
    let mut p = plan(&input(&gpus, &outs));
    let dmabuf_before = p
        .routes
        .iter()
        .filter(|r| r.copy == CopyPath::DmaBuf)
        .count();
    assert_eq!(dmabuf_before, 1);
    let mut changes = 0;
    for _ in 0..5 {
        for connector in [1, 2, 3, 99] {
            if p.downgrade_route(connector) {
                changes += 1;
            }
        }
    }
    // Bounded: each DMA-BUF route changes at most once, however many failures repeat.
    assert_eq!(changes, dmabuf_before);
    // Monotonic: no route ever returns to DMA-BUF, and in-place routes are never copied.
    assert!(p.routes.iter().all(|r| r.copy != CopyPath::DmaBuf));
    assert_eq!(p.routes[0].copy, CopyPath::InPlace);
    assert_eq!(p.routes[1].copy, CopyPath::InPlace);
    assert_eq!(p.routes[2].copy, CopyPath::CpuUpload);
    assert!(!p.downgrade_route(3));
}
