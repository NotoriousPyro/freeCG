<cfscript>
function redrawSwatch() {
  paintSwatch();
}
</cfscript>
<cfquery name="palette">
SELECT count(id) FROM colors WHERE id = #paintSwatch()#
</cfquery>
