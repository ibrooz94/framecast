# Making a video with the Framecast prompt

`VIDEO-PROMPT.md` is a ready-made message for an AI chat (Claude, ChatGPT,
Gemini). Paste it with your script under it, and the AI writes an `.html` file
that Framecast turns into an MP4.

1. **Paste the prompt and your script in one message.** Copy `VIDEO-PROMPT.md`
   (or use **Copy prompt + script** on the website's Prompt page). Under it, write
   or paste your video: the words, numbers, names and links to show, the
   length, and the look if you have one in mind.
2. **Get the file.** The AI builds the video straight away. It never makes up
   facts: anything missing shows as a placeholder like `[launch date]`, and it
   lists those at the end with a few quick questions. Want to see the scenes
   first? Add "plan first" to your message.
3. **Check it.** Drag the file into the player at framecast.bruh.top (or the
   desktop app). Double-clicking the file also plays it in your browser, while
   you're online: it loads the Framecast runtime from framecast.bruh.top (or
   from jsDelivr if that's blocked).
4. **Fix things as you go.** In the same chat, say what to change ("scene 2:
   say 1,200 cakes", "use green #00a86b"). The AI edits only what changes.
   - **Too fast or slow?** Change it yourself, without the AI: in the file, find
     `<body data-pace="1">` and make the number bigger to slow down (1.3 = 30%
     slower) or smaller to speed up.
5. **Export.** Pick a shape (the same file works as 16:9, 9:16 and 1:1) and
   click **Export video**.

**Converting a page you already have:** paste the prompt, attach your animated
`.html` and say "convert this". It keeps your design and only swaps the
animation code for Framecast's, so the page can be exported.

**Saving tokens on free plans:** put everything you know in the first message,
and make corrections in the same chat (the AI only edits what changes). For a
big rework, start a new chat: paste the prompt, attach your `.html` and describe
the change.

**Problems:**
- *The file shows code instead of a video:* it isn't named `.html`. Rename it.
- *Blank or stuck preview:* tell the AI "the preview is blank, please check for
  JavaScript errors".
