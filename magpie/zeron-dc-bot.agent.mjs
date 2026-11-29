// Magpie Agent Plugin for zeron-dc-bot
// Install with: magpie plugin add ./magpie/zeron-dc-bot.agent.mjs

export const agent = {
  id: "zeron-dc-bot",
  name: "Zeron Discord Bot",
  aliases: ["zeron-bot", "jaadu"],
  config: "~/.config/zeron-dc-bot/magpie.json",
  format: "json",
  model: "model",
};
/
export function connect({ gateway, model, models }) {
  return {
    gatewayUrl: gateway.v1,
    ...(gateway.key ? { gatewayKey: gateway.key } : {}),
    ...(model ? { model } : {}),
    ...(Array.isArray(models) ? { models } : {}),
  };
}
