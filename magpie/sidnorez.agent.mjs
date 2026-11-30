// Magpie Agent Plugin for Sidnorez
// Install with: magpie plugin add ./magpie/sidnorez.agent.mjs

export const agent = {
  id: "sidnorez",
  name: "Sidnorez",
  aliases: ["sidnorez-bot", "jaadu"],
  config: "~/.config/sidnorez/magpie.json",
  format: "json",
  model: "model",
};

export function connect({ gateway, model, models }) {
  return {
    gatewayUrl: gateway.v1,
    ...(gateway.key ? { gatewayKey: gateway.key } : {}),
    ...(model ? { model } : {}),
    ...(Array.isArray(models) ? { models } : {}),
  };
}
