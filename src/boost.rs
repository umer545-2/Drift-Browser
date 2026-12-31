//! Boosts: a person's own look and behavior for a site.

use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Boost {
    pub host: String,
    pub dark: bool,
    pub font: String,
    pub css: String,
    pub js: String,
    /// Selectors of elements the person chose to hide.
    pub hide: Vec<String>,
}

impl Boost {
    fn styles(&self) -> String {
        let mut s = String::new();
        if self.dark {
            s += "html{filter:invert(.92) hue-rotate(180deg)!important;background:#fff!important}\
                  img,video,picture,canvas,iframe,[style*='background-image']{filter:invert(1) hue-rotate(180deg)!important}\
                  picture img{filter:none!important}";
        }
        let font: String = self.font.chars().filter(|c| c.is_alphanumeric() || " -".contains(*c)).collect();
        if !font.is_empty() {
            s += &format!("*:not(code,pre,kbd,i,[class*=icon]){{font-family:{font}!important}}");
        }
        for h in &self.hide {
            s += &format!("{h}{{display:none!important}}");
        }
        s + &self.css
    }

    /// Safe to run repeatedly. Constructed style sheets also work on sites
    /// that forbid inline styles.
    pub fn script(&self, finished: bool) -> String {
        let css = json!(self.styles());
        let js = if finished && !self.js.trim().is_empty() {
            format!(
                "if(!window.__driftBoosted){{window.__driftBoosted=true;try{{(new Function({}))()}}catch(e){{console.error('Boost:',e)}}}}",
                json!(self.js)
            )
        } else {
            String::new()
        };
        format!(
            "(()=>{{let s=window.__driftSheet;if(!s){{s=window.__driftSheet=new CSSStyleSheet()}}\
             if(!document.adoptedStyleSheets.includes(s))document.adoptedStyleSheets=[...document.adoptedStyleSheets,s];\
             s.replaceSync({css});{js}}})()"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_carries_every_part_safely() {
        let b = Boost {
            dark: true,
            font: "Georgia;}body{x".into(),
            css: "a{color:red}/*\"*/".into(),
            js: "alert('hi')".into(),
            hide: vec!["#ad".into()],
            ..Default::default()
        };
        let s = b.script(true);
        for part in ["invert(.92)", "#ad{display:none", "Georgiabodyx!important", "a{color:red}/*\\\"*/", "new Function(\"alert('hi')\")"] {
            assert!(s.contains(part), "{part}");
        }
        assert!(!b.script(false).contains("alert"));
    }
}
