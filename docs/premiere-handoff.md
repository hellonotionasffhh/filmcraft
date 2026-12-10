# Moving an editable cut between FilmCraft and Premiere Pro

Keep the working FilmCraft document in `.fcproj` and the working Premiere
document in `.prproj`. Exchange editable timelines as **Final Cut Pro 7 XML**
(the `.xml` file whose root is `xmeml`), not modern Final Cut Pro `.fcpxml`.
The XML references your original media; it does not include the footage.

- **FilmCraft → Premiere:** In FilmCraft select the timeline, then choose
  **File > Export > Final Cut Pro XML (Premiere)**. Review the Translation
  Report if there is one. In Premiere choose **File > Import** and select
  the `.xml`; relink the media if the paths have moved. Save the resulting
  Premiere project normally.
- **Premiere → FilmCraft:** In Premiere choose **File > Export > Final Cut
  Pro XML**, then use **File > Import** in FilmCraft. Alternatively open or
  import a supported native `.prproj` directly in FilmCraft. FilmCraft treats
  that document as a read-only source and saves your working copy separately.

This workflow is for clips, track order, source and edit points, supported links,
and other interoperable timeline data. Titles and adjustment layers may be
skipped, and effects, plugins, transitions, color, audio automation, and advanced
retimes cannot be assumed to look or sound identical. Export captions to
**SRT** separately, and send a reference video/mix for comparison. For Premiere-
only effects, render replacement clips if the recipient needs the exact result.
Do not rename an XML or FilmCraft project to `.prproj`.

Sources: [Adobe's Final Cut Pro XML export guidance](https://helpx.adobe.com/uk/premiere/desktop/render-and-export/export-files/export-a-project-as-a-final-cut-pro-xml-file.html),
[Adobe's distinction between FCPXML and importable legacy XML](https://helpx.adobe.com/premiere/desktop/organize-media/import-files/migrate-from-final-cut-pro-x.html),
and [Apple's xmeml interchange specification](https://developer.apple.com/library/archive/documentation/AppleApplications/Reference/FinalCutPro_XML/Basics/Basics.html).
