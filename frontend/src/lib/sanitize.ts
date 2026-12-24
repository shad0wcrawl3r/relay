import DOMPurify from "dompurify";

// Cleans HTML other people wrote before it goes into Relay's own page. Removing
// scripts isn't enough there: a <style>, a style or class attribute, a form or a
// remote image can restyle the app, ask for a password or report who read it.

// Plane descriptions and comments: only the text markup Relay renders. No
// class (the app's own utility classes could cover the window) and no style.
const PLANE_TAGS = [
  ..."p br hr div span h1 h2 h3 h4 h5 h6 ul ol li label blockquote pre code".split(" "),
  ..."a img figure figcaption strong b em i u s del strike sub sup mark kbd".split(" "),
  ..."table thead tbody tfoot tr th td".split(" "),
];
const PLANE_ATTR = ["href", "src", "alt", "title", "colspan", "rowspan", "start", "data-type", "data-checked"];

/** Plane HTML, with remote images replaced by their description, as in the native app. */
export function cleanPlaneHTML(html: string): string {
  const body = DOMPurify.sanitize(html, {
    ALLOWED_TAGS: PLANE_TAGS,
    ALLOWED_ATTR: PLANE_ATTR,
    ALLOW_DATA_ATTR: false,
    ALLOW_ARIA_ATTR: false,
    // An inert document: nothing in it loads while the images are swapped out.
    RETURN_DOM: true,
  });
  body.querySelectorAll("img").forEach((img) => {
    if (!img.getAttribute("src")?.startsWith("data:")) img.replaceWith(`[image: ${img.getAttribute("alt") || "image"}]`);
  });
  return body.innerHTML;
}

// The classes the editor preview adds itself, and marked's code language.
const PREVIEW_CLASS = /^(img-placeholder|embed-note|language-\S+)$/;

/**
 * The editor's preview of the user's own article. It keeps images, remote ones
 * included (showing them is the point), but nothing that restyles or submits.
 */
export function cleanPreviewHTML(html: string): string {
  const body = DOMPurify.sanitize(html, {
    FORBID_TAGS: ["style", "form", "button", "textarea", "select", "dialog", "map", "area"],
    FORBID_ATTR: ["style", "background"],
    RETURN_DOM: true,
  });
  body.querySelectorAll("[class]").forEach((el) => {
    if (!PREVIEW_CLASS.test(el.getAttribute("class")!)) el.removeAttribute("class");
  });
  // Markdown task lists are disabled checkboxes; no other input stays.
  body.querySelectorAll("input").forEach((el) => {
    if (el.type !== "checkbox") el.remove();
    else el.disabled = true;
  });
  return body.innerHTML;
}
