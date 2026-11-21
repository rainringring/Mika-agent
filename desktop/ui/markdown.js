"use strict";

const markdown = window.markdownit({ html: false, breaks: true, linkify: true });
markdown.validateLink = url => /^https:\/\//i.test(url);
markdown.renderer.rules.link_open = (tokens, index, options, _env, renderer) => {
  const link = tokens[index];
  link.attrSet("data-web-url", link.attrGet("href"));
  link.attrSet("href", "#");
  return renderer.renderToken(tokens, index, options);
};
markdown.renderer.rules.image = (tokens, index) => markdown.utils.escapeHtml(tokens[index].content);

markdown.use(window.mdItPluginTex.tex, {
  delimiters: "all",
  mathFence: true,
  render(source, displayMode) {
    if (source.length <= 4096) {
      try {
        return window.katex.renderToString(source, {
          displayMode,
          output: "mathml",
          trust: false,
          maxExpand: 300,
          maxSize: 12,
        });
      } catch (error) {
        if (!(error instanceof window.katex.ParseError)) throw error;
      }
    }
    const text = displayMode ? "$$" + source + "$$" : "$" + source + "$";
    return markdown.utils.escapeHtml(text);
  },
});

function renderMarkdown(target, source) {
  try {
    target.innerHTML = markdown.render(source);
  } catch (error) {
    console.error("Markdown rendering failed", error);
    target.textContent = source;
  }
}
