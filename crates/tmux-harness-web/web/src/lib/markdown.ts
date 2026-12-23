import DOMPurify from 'dompurify'
import hljs from 'highlight.js/lib/common'
import nix from 'highlight.js/lib/languages/nix'
import { Marked } from 'marked'

hljs.registerLanguage('nix', nix)

const escape = (text: string) =>
  text.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;').replaceAll('"', '&quot;')

/** Code as markup with highlight.js's classes; plain where the language is unknown. */
export function highlight(text: string, language = ''): string {
  if (!hljs.getLanguage(language) || text.length > 50_000) return escape(text)
  return hljs.highlight(text, { language, ignoreIllegals: true }).value
}

const marked = new Marked({
  gfm: true,
  renderer: {
    // Tags in an answer are text the agent writes about, not markup for this page
    html: ({ text }) => escape(text),
    code({ text, lang }) {
      const language = lang?.match(/^[\w+#.-]+/)?.[0] ?? ''
      return `<div class="code" data-lang="${escape(language)}"><pre><code>${highlight(text, language.toLowerCase())}</code></pre></div>`
    },
  },
})

DOMPurify.addHook('uponSanitizeAttribute', (_, data) => {
  if (data.attrName === 'class' && !/^(code|hljs-[\w -]+)$/.test(data.attrValue)) data.keepAttr = false
})
DOMPurify.addHook('afterSanitizeAttributes', (node) => {
  if (node.tagName !== 'A') return
  // A path in the repository leads nowhere here
  if (!/^(https?:|mailto:)/i.test(node.getAttribute('href') ?? '')) node.removeAttribute('href')
  node.setAttribute('target', '_blank')
  node.setAttribute('rel', 'noopener noreferrer')
})

export const render = (markdown: string) =>
  DOMPurify.sanitize(marked.parse(markdown, { async: false }), {
    USE_PROFILES: { html: true },
    FORBID_TAGS: ['style', 'form', 'button', 'textarea', 'select', 'img', 'audio', 'video'],
    FORBID_ATTR: ['style', 'id', 'name'],
  })
