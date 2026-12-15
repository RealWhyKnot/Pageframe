use markup5ever::local_name;
use pageframe_traits::node_id::NodeId;

use crate::BaseDocument;
use crate::popover::PopoverAction;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Command {
    ShowModal,
    Close,
    RequestClose,
    Popover(PopoverAction),
}

impl Command {
    fn parse(value: &str) -> Option<Self> {
        let lower = value.to_ascii_lowercase();
        Some(match lower.as_str() {
            "show-modal" => Self::ShowModal,
            "close" => Self::Close,
            "request-close" => Self::RequestClose,
            "show-popover" => Self::Popover(PopoverAction::Show),
            "hide-popover" => Self::Popover(PopoverAction::Hide),
            "toggle-popover" => Self::Popover(PopoverAction::Toggle),
            _ => return None,
        })
    }
}

impl BaseDocument {
    fn invoker_element(&self, invoker: NodeId) -> Option<&crate::node::ElementData> {
        let element = self.nodes.get(invoker)?.element_data()?;
        let is_invoker = element.name.local == local_name!("button") || element.is_button_input();
        (is_invoker && !element.is_disabled()).then_some(element)
    }

    fn referenced(&self, invoker: NodeId, attribute: &str) -> Option<NodeId> {
        let element = self.invoker_element(invoker)?;
        let id = element
            .attrs()
            .iter()
            .find(|attr| &*attr.name.local == attribute)?
            .value
            .clone();
        self.get_element_by_id(&id)
    }

    fn command_of(&self, invoker: NodeId) -> Option<(NodeId, Command)> {
        let element = self.invoker_element(invoker)?;
        if element.name.local != local_name!("button") {
            return None;
        }
        let command = Command::parse(element.attr(local_name!("command"))?)?;
        Some((self.referenced(invoker, "commandfor")?, command))
    }

    fn popover_target_action(&self, invoker: NodeId) -> Option<(NodeId, PopoverAction)> {
        let target = self.referenced(invoker, "popovertarget")?;
        self.popover_mode(target)?;
        let action = match self
            .invoker_element(invoker)?
            .attr(local_name!("popovertargetaction"))
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("show") => PopoverAction::Show,
            Some("hide") => PopoverAction::Hide,
            _ => PopoverAction::Toggle,
        };
        Some((target, action))
    }

    pub(crate) fn popover_target_of(&self, invoker: NodeId) -> Option<NodeId> {
        if let Some((target, Command::Popover(_))) = self.command_of(invoker) {
            return self.popover_mode(target).map(|_| target);
        }
        self.popover_target_action(invoker)
            .map(|(target, _)| target)
    }

    pub(crate) fn activate_invoker(&mut self, invoker: NodeId) -> bool {
        if let Some((target, command)) = self.command_of(invoker) {
            return match command {
                Command::Popover(action) => {
                    self.popover_mode(target).is_some()
                        && self.run_popover_action(target, action, invoker)
                }
                Command::ShowModal => self.show_modal_dialog(target),
                Command::Close => {
                    let value = self
                        .nodes
                        .get(invoker)
                        .and_then(|node| node.attr(local_name!("value")))
                        .map(str::to_owned);
                    self.close_dialog(target, value.as_deref())
                }
                Command::RequestClose => self.request_close_dialog(target),
            };
        }
        if let Some((target, action)) = self.popover_target_action(invoker) {
            return self.run_popover_action(target, action, invoker);
        }
        false
    }
}
