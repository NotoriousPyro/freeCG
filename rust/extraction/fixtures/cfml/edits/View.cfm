<cfscript>
function redrawSwatch() {
  eraseSwatch();
}
</cfscript>
<cfquery name="palette">
SELECT count(id) FROM colors WHERE id = #paintSwatch()#
</cfquery>
