use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result, bail, ensure};
use cosmic_client_toolkit::{
    self as cctk,
    cosmic_protocols::{
        toplevel_info::v1::client::{
            zcosmic_toplevel_handle_v1 as window, zcosmic_toplevel_info_v1 as window_list,
        },
        workspace::v2::client::zcosmic_workspace_handle_v2 as cosmic_workspace,
    },
    wayland_protocols::ext::workspace::v1::client::ext_workspace_handle_v1 as workspace,
    workspace::{Workspace, WorkspaceHandler, WorkspaceState},
};
use smithay_client_toolkit::{
    delegate_output, delegate_registry,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, event_created_child,
    globals::registry_queue_init, protocol::wl_output::WlOutput,
};

pub fn activate_workspace(id: &str) -> Result<Option<[u32; 2]>> {
    let (mut state, mut queue) = Display::connect()?;

    let handle = {
        let mut matches = state
            .workspaces
            .workspaces()
            .filter(|w| w.id.as_deref() == Some(id));
        let target = matches
            .next()
            .with_context(|| format!("No workspace with ID {id}"))?;
        ensure!(matches.next().is_none(), "Multiple workspaces with ID {id}");
        target.handle.clone()
    };
    let output = state.get_workspace_output(&handle)?;
    let outputs: Vec<_> = state.outputs.outputs().collect();
    ensure!(
        outputs.contains(output),
        "Workspace monitor is no longer connected"
    );
    let keys = if outputs.len() == 1 || state.get_focused_output() == Some(output) {
        None
    } else {
        Some(get_monitor_keys(&state, &outputs, output)?)
    };

    let manager = state.workspaces.workspace_manager().get()?;
    handle.activate();
    manager.commit();
    queue.roundtrip(&mut state)?;
    ensure!(
        state.is_workspace_active(&handle),
        "COSMIC did not activate workspace {id}"
    );
    Ok(keys)
}

pub fn swap_active_workspaces() -> Result<Option<[u32; 2]>> {
    let (mut state, mut queue) = Display::connect()?;
    let outputs: Vec<_> = state.outputs.outputs().collect();
    let [first_output, second_output] = outputs.as_slice() else {
        bail!("Swapping workspaces requires two connected monitors");
    };
    let focus_destination = state.get_focused_output().map(|focused| {
        if focused == first_output {
            second_output
        } else {
            first_output
        }
    });
    let keys = focus_destination
        .map(|output| get_monitor_keys(&state, &outputs, output))
        .transpose()?;

    let (first_handle, second_handle) = {
        let first_group = state.get_workspaces_on(first_output)?;
        let second_group = state.get_workspaces_on(second_output)?;
        let index = first_group
            .iter()
            .position(|w| w.state.contains(workspace::State::Active))
            .context("The first monitor has no active workspace")?;
        let first = first_group[index];
        let second = second_group
            .iter()
            .copied()
            .find(|w| w.state.contains(workspace::State::Active))
            .context("The second monitor has no active workspace")?;
        let first_mover = get_movable_workspace(first)?;
        let second_mover = get_movable_workspace(second)?;
        let manager = state.workspaces.workspace_manager().get()?;

        // The second workspace takes the first's slot, relative to a neighbor
        // that is already on the first monitor. No intermediate query needed.
        let (anchor, insert_before) = if let Some(next) = first_group.get(index + 1) {
            (*next, true)
        } else {
            let previous = index
                .checked_sub(1)
                .map(|i| first_group[i])
                .context("No neighboring workspace to anchor the swap")?;
            (previous, false)
        };
        first_mover.move_before(&second.handle, 0);
        if insert_before {
            second_mover.move_before(&anchor.handle, 0);
        } else {
            second_mover.move_after(&anchor.handle, 0);
        }
        for workspace in [&first.handle, &second.handle] {
            workspace.activate();
            // Activating the already active workspace clears COSMIC's slide
            // animation, which would otherwise animate from an empty slot.
            workspace.activate();
        }
        manager.commit();
        (first.handle.clone(), second.handle.clone())
    };
    queue.roundtrip(&mut state)?;
    ensure!(
        state.get_workspace_output(&first_handle)? == second_output
            && state.get_workspace_output(&second_handle)? == first_output
            && state.is_workspace_active(&first_handle)
            && state.is_workspace_active(&second_handle),
        "COSMIC did not complete the workspace swap",
    );
    Ok(keys)
}

fn get_movable_workspace(
    workspace: &Workspace,
) -> Result<&cosmic_workspace::ZcosmicWorkspaceHandleV2> {
    ensure!(
        workspace.id.is_some(),
        "Both active workspaces must be pinned to swap them"
    );
    workspace
        .cosmic_handle
        .as_ref()
        .filter(|handle| {
            handle.version() >= 2
                && workspace
                    .cosmic_capabilities
                    .contains(cosmic_workspace::WorkspaceCapabilities::Move)
        })
        .context("COSMIC does not support moving this workspace")
}

fn get_monitor_keys(state: &Display, outputs: &[WlOutput], target: &WlOutput) -> Result<[u32; 2]> {
    let [first, second] = outputs else {
        bail!("Moving keyboard focus requires two side-by-side monitors");
    };
    let first = state
        .outputs
        .info(first)
        .context("Missing first monitor details")?;
    let second = state
        .outputs
        .info(second)
        .context("Missing second monitor details")?;
    let (first_x, first_y) = first
        .logical_position
        .context("Missing first monitor position")?;
    let (second_x, second_y) = second
        .logical_position
        .context("Missing second monitor position")?;
    let (_, first_height) = first.logical_size.context("Missing first monitor size")?;
    let (_, second_height) = second.logical_size.context("Missing second monitor size")?;
    ensure!(
        first_x != second_x
            && first_y < second_y + second_height
            && second_y < first_y + first_height,
        "The monitors must be side by side"
    );

    // The pointer and keyboard may disagree about the current monitor.
    // A step away (which may be a no-op) then towards the destination
    // enters it from the other monitor and restores its focus history.
    const FOCUS_LEFT: u32 = 183;
    const FOCUS_RIGHT: u32 = 184;
    let target_is_left = if first_x < second_x {
        target == &outputs[0]
    } else {
        target == &outputs[1]
    };
    Ok(if target_is_left {
        [FOCUS_RIGHT, FOCUS_LEFT]
    } else {
        [FOCUS_LEFT, FOCUS_RIGHT]
    })
}

struct Display {
    registry: RegistryState,
    outputs: OutputState,
    workspaces: WorkspaceState,
    windows: HashMap<window::ZcosmicToplevelHandleV1, WindowFocus>,
}

impl Display {
    fn connect() -> Result<(Self, EventQueue<Self>)> {
        let connection = Connection::connect_to_env().context("Connecting to COSMIC")?;
        let (globals, mut queue) = registry_queue_init(&connection)?;
        let qh = queue.handle();
        let registry = RegistryState::new(&globals);
        let outputs = OutputState::new(&globals, &qh);
        let workspaces = WorkspaceState::new(&registry, &qh);
        // Version 1 delivers the initial focus state when bound, rather than
        // waiting for a later compositor refresh. The workspace API is separate.
        let _window_list =
            registry.bind_one::<window_list::ZcosmicToplevelInfoV1, _, _>(&qh, 1..=1, ())?;
        let mut state = Self {
            registry,
            outputs,
            workspaces,
            windows: HashMap::new(),
        };
        queue.roundtrip(&mut state)?;
        // The toolkit requests each COSMIC workspace extension while processing
        // the initial list. Finish those requests without waiting on window updates.
        queue.roundtrip(&mut state)?;
        Ok((state, queue))
    }

    fn get_workspace_output(&self, handle: &workspace::ExtWorkspaceHandleV1) -> Result<&WlOutput> {
        let group = self
            .workspaces
            .workspace_groups()
            .find(|group| group.workspaces.contains(handle))
            .context("Workspace is not attached to any monitor")?;
        let [output] = group.outputs.as_slice() else {
            bail!("The workspace must belong to a single monitor");
        };
        Ok(output)
    }

    fn get_workspaces_on(&self, output: &WlOutput) -> Result<Vec<&Workspace>> {
        let group = self
            .workspaces
            .workspace_groups()
            .find(|group| group.outputs.as_slice() == std::slice::from_ref(output))
            .context("Swapping requires separate workspaces per monitor")?;
        let mut workspaces: Vec<_> = group
            .workspaces
            .iter()
            .map(|handle| {
                self.workspaces
                    .workspace_info(handle)
                    .expect("Workspace group contains an unknown handle")
            })
            .collect();
        workspaces.sort_unstable_by(|a, b| a.coordinates.cmp(&b.coordinates));
        Ok(workspaces)
    }

    fn is_workspace_active(&self, handle: &workspace::ExtWorkspaceHandleV1) -> bool {
        self.workspaces
            .workspace_info(handle)
            .is_some_and(|w| w.state.contains(workspace::State::Active))
    }

    fn get_focused_output(&self) -> Option<&WlOutput> {
        let mut outputs = self
            .windows
            .values()
            .filter(|window| {
                // An off-screen window can retain its last reported activation flag.
                window.active
                    && window
                        .workspaces
                        .iter()
                        .any(|handle| self.is_workspace_active(handle))
            })
            .flat_map(|window| &window.outputs);
        let output = outputs.next()?;
        // A monitor can unplug before its last window-state event arrives.
        (outputs.all(|other| other == output) && self.outputs.info(output).is_some())
            .then_some(output)
    }
}

#[derive(Default)]
struct WindowFocus {
    active: bool,
    outputs: HashSet<WlOutput>,
    workspaces: HashSet<workspace::ExtWorkspaceHandleV1>,
}

impl Dispatch<window_list::ZcosmicToplevelInfoV1, ()> for Display {
    fn event(
        state: &mut Self,
        _: &window_list::ZcosmicToplevelInfoV1,
        event: window_list::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let window_list::Event::Toplevel { toplevel } = event {
            let previous = state.windows.insert(toplevel, WindowFocus::default());
            assert!(previous.is_none(), "Duplicate toplevel announcement");
        }
    }

    event_created_child!(Display, window_list::ZcosmicToplevelInfoV1, [
        window_list::EVT_TOPLEVEL_OPCODE => (window::ZcosmicToplevelHandleV1, ())
    ]);
}

impl Dispatch<window::ZcosmicToplevelHandleV1, ()> for Display {
    fn event(
        state: &mut Self,
        handle: &window::ZcosmicToplevelHandleV1,
        event: window::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let info = state
            .windows
            .get_mut(handle)
            .expect("Event for unannounced toplevel");
        match event {
            window::Event::State { state } => {
                let (states, remainder) = state.as_chunks::<4>();
                assert!(remainder.is_empty(), "Malformed toplevel state array");
                info.active = states
                    .iter()
                    .any(|bytes| u32::from_ne_bytes(*bytes) == window::State::Activated as u32);
            }
            window::Event::OutputEnter { output } => {
                info.outputs.insert(output);
            }
            window::Event::OutputLeave { output } => {
                info.outputs.remove(&output);
            }
            window::Event::ExtWorkspaceEnter { workspace } => {
                info.workspaces.insert(workspace);
            }
            window::Event::ExtWorkspaceLeave { workspace } => {
                info.workspaces.remove(&workspace);
            }
            window::Event::Closed => {
                state.windows.remove(handle);
            }
            _ => {} // Other events describe properties unrelated to keyboard focus.
        }
    }
}

impl ProvidesRegistryState for Display {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }

    smithay_client_toolkit::registry_handlers!(OutputState);
}

impl OutputHandler for Display {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
}

impl WorkspaceHandler for Display {
    fn workspace_state(&mut self) -> &mut WorkspaceState {
        &mut self.workspaces
    }
    fn done(&mut self) {}
}

cctk::delegate_workspace!(Display);
delegate_output!(Display);
delegate_registry!(Display);
