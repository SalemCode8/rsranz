use std::collections::HashMap;

use super::types::{AppState, BadgeCounts, ServiceItem, ServiceRuntime, Workspace};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadGroup {
    pub workspace: Workspace,
    pub services: Vec<(ServiceItem, BadgeCounts)>,
}

/// Every service that shows a badge, by workspace, in the order of the rail.
pub fn unread_groups(
    state: &AppState,
    runtime: &HashMap<String, ServiceRuntime>,
) -> Vec<UnreadGroup> {
    let unread = |service: &ServiceItem| {
        let badge = service.options.visible_badge(runtime.get(&service.id)?.badge);
        (badge != BadgeCounts::default()).then(|| (service.clone(), badge))
    };
    state
        .workspaces
        .iter()
        .map(|workspace| UnreadGroup {
            workspace: workspace.clone(),
            services: state
                .services_in_workspace(&workspace.id)
                .into_iter()
                .filter_map(unread)
                .collect(),
        })
        .filter(|group| !group.services.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_follow_the_workspaces_and_leave_out_what_is_read() {
        let mut n = 0;
        let mut make_id = || {
            n += 1;
            format!("id-{n}")
        };
        let mut state = AppState::initial_with_id(&mut make_id);
        let main = state.active_workspace_id.clone();
        let quiet = state.create_workspace("Quiet", "", "", &mut make_id).unwrap();
        let work = state.create_workspace("Work", "", "", &mut make_id).unwrap();
        let mut runtime = HashMap::new();
        let mut add = |name: &str, workspace: &str, direct: u32, indirect: bool| {
            let id = state
                .create_service(name, "example.com", Some(workspace), "", "", false, &mut make_id)
                .unwrap();
            let badge = BadgeCounts { direct, indirect };
            runtime.insert(id, ServiceRuntime { badge, ..Default::default() });
        };
        add("Chat", &work, 3, false);
        add("Mail", &main, 0, true);
        add("Read", &main, 0, false);
        add("Docs", &quiet, 0, false);
        add("Tasks", &work, 0, true);
        state
            .create_service("Not loaded", "example.com", None, "", "", false, &mut make_id)
            .unwrap();

        let groups = unread_groups(&state, &runtime);
        let found: Vec<(&str, Vec<(&str, u32)>)> = groups
            .iter()
            .map(|group| {
                let services = group.services.iter();
                let services = services.map(|(s, badge)| (s.name.as_str(), badge.direct));
                (group.workspace.name.as_str(), services.collect())
            })
            .collect();
        assert_eq!(
            found,
            [("Main", vec![("Mail", 0)]), ("Work", vec![("Chat", 3), ("Tasks", 0)])]
        );

        for service in &mut state.services {
            match service.name.as_str() {
                "Mail" => service.options.show_activity_dot = false,
                "Chat" => service.options.show_unread_count = false,
                "Tasks" => service.options.enabled = false,
                _ => {}
            }
        }
        let groups = unread_groups(&state, &runtime);
        assert_eq!(groups.len(), 1);
        let (service, badge) = &groups[0].services[0];
        assert_eq!((service.name.as_str(), groups[0].services.len()), ("Chat", 1));
        assert_eq!(*badge, BadgeCounts { direct: 0, indirect: true });
    }
}
