// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

@file:OptIn(ExperimentalCompilerApi::class, SymbolInternals::class, DirectDeclarationsAccess::class)

package oracle

import java.io.File
import java.io.PrintWriter
import org.jetbrains.kotlin.*
import org.jetbrains.kotlin.com.intellij.lang.LighterASTNode
import org.jetbrains.kotlin.com.intellij.psi.PsiNameIdentifierOwner
import org.jetbrains.kotlin.compiler.plugin.*
import org.jetbrains.kotlin.config.CompilerConfiguration
import org.jetbrains.kotlin.diagnostics.*
import org.jetbrains.kotlin.fir.*
import org.jetbrains.kotlin.fir.analysis.checkers.MppCheckerKind
import org.jetbrains.kotlin.fir.analysis.checkers.context.CheckerContext
import org.jetbrains.kotlin.fir.analysis.checkers.declaration.*
import org.jetbrains.kotlin.fir.analysis.extensions.FirAdditionalCheckersExtension
import org.jetbrains.kotlin.fir.declarations.*
import org.jetbrains.kotlin.fir.expressions.*
import org.jetbrains.kotlin.fir.extensions.*
import org.jetbrains.kotlin.fir.references.*
import org.jetbrains.kotlin.fir.resolve.providers.*
import org.jetbrains.kotlin.fir.resolve.toSymbol
import org.jetbrains.kotlin.fir.symbols.*
import org.jetbrains.kotlin.fir.symbols.impl.*
import org.jetbrains.kotlin.fir.types.*
import org.jetbrains.kotlin.fir.visitors.FirVisitorVoid
import org.jetbrains.kotlin.lexer.KtTokens
import org.jetbrains.kotlin.name.*

/**
 * Compiler plugin that writes what kotlinc binds every name to, one tab-separated line per use. See
 * JavaOracle.java for the columns. Kinds are call, ref, type, annotation and import. A property or
 * object that stands before a dot is a type, as in the graph.
 *
 * Build a jar with a line `oracle.Registrar` in
 * META-INF/services/org.jetbrains.kotlin.compiler.plugin.CompilerPluginRegistrar:
 *
 *     kotlinc KotlinOracle.kt -cp kotlin-compiler-embeddable.jar -d oracle.jar
 *
 * and run the compiler of the same version (2.2.0) with it. The names are bound before errors stop
 * the compiler, so missing dependencies only leave some of them out:
 *
 *     java -Doracle.root=ROOT -Doracle.out=oracle.tsv org.jetbrains.kotlin.cli.jvm.K2JVMCompiler
 *         -Xplugin=oracle.jar -cp CLASSPATH -d SCRATCH SOURCES...
 */
class Registrar : CompilerPluginRegistrar() {
    override val supportsK2 = true
    override fun ExtensionStorage.registerExtensions(configuration: CompilerConfiguration) =
        FirExtensionRegistrarAdapter.registerExtension(object : FirExtensionRegistrar() {
            override fun ExtensionRegistrarContext.configurePlugin() { +::Checkers }
        })
}

class Checkers(session: FirSession) : FirAdditionalCheckersExtension(session) {
    override val declarationCheckers = object : DeclarationCheckers() {
        override val fileCheckers: Set<FirFileChecker> = setOf(Files)
    }
}

object Files : FirFileChecker(MppCheckerKind.Common) {
    private val root = File(System.getProperty("oracle.root")).canonicalFile
    private val out = PrintWriter(File(System.getProperty("oracle.out")).bufferedWriter())

    fun relative(path: String?) = path?.let { File(it).canonicalFile.relativeToOrNull(root)?.invariantSeparatorsPath }
        ?.takeUnless { it.startsWith("..") }

    context(context: CheckerContext, reporter: DiagnosticReporter)
    override fun check(declaration: FirFile) = synchronized(out) {
        val path = declaration.sourceFile?.path
        val name = relative(path) ?: return
        declaration.acceptChildren(Uses(context.session, declaration, name, File(path!!).readText(), out))
        out.flush()
    }
}

private class Uses(val session: FirSession, val file: FirFile, val path: String, val text: String, val out: PrintWriter) : FirVisitorVoid() {
    private val starts = listOf(0) + text.indices.filter { text[it] == '\n' }.map { it + 1 }

    private fun row(kind: String, offset: Int, name: String, target: String) {
        val line = starts.binarySearch(offset).let { if (it < 0) -it - 2 else it }
        out.print("$path\t$kind\t${line + 1}\t${offset - starts[line]}\t$name\t$target\n")
    }

    private fun name(source: KtSourceElement): Pair<Int, String>? {
        val tree = source.treeStructure
        val own = source.lighterASTNode
        val found = if (own.tokenType == KtTokens.IDENTIFIER) own else source.children(own).find { it.tokenType == KtTokens.IDENTIFIER }
        return found?.let { source.startOffset - tree.getStartOffset(own) + tree.getStartOffset(it) to tree.toString(it).toString() }
    }

    private fun KtSourceElement.children(node: LighterASTNode): List<LighterASTNode> {
        val found = org.jetbrains.kotlin.com.intellij.openapi.util.Ref<Array<LighterASTNode?>>()
        treeStructure.getChildren(node, found)
        return found.get()?.filterNotNull().orEmpty()
    }

    /** File, offset and name of a declaration, or nothing for one without a source. */
    private fun target(symbol: FirBasedSymbol<*>?): String {
        val none = "\t\t\t1"
        val own = when (symbol) {
            null -> return "\t\t\t0"
            is FirConstructorSymbol -> symbol.resolvedReturnTypeRef.coneType.toSymbol(session) ?: return none
            is FirCallableSymbol<*> -> symbol.unwrapFakeOverrides()
            else -> symbol
        }
        val source = own.source ?: return none
        val psi = source.psi
        if (psi != null) {
            val name = (psi as? PsiNameIdentifierOwner)?.nameIdentifier ?: return none
            val file = Files.relative(psi.containingFile.virtualFile?.path) ?: return none
            return "$file\t${name.textRange.startOffset}\t${name.text}\t1"
        }
        val container = when (own) {
            is FirCallableSymbol<*> -> own.moduleData.session.firProvider.getFirCallableContainerFile(own)
            is FirClassLikeSymbol<*> -> own.moduleData.session.firProvider.getFirClassifierContainerFileIfAny(own)
            else -> null
        } ?: file
        val file = Files.relative(container.sourceFile?.path) ?: return none
        val (offset, name) = name(source) ?: return none
        return "$file\t$offset\t$name\t1"
    }

    override fun visitElement(element: FirElement) {
        if (element is FirStatement) use(element)
        if (element is FirClass) for (base in element.superTypeRefs) {
            val source = base.source?.takeIf { it.kind is KtRealSourceElementKind } ?: continue
            val type = (base as? FirResolvedTypeRef)?.coneType
            val symbol = type?.takeUnless { it is ConeErrorType }?.let { it.abbreviatedTypeOrSelf.toSymbol(session) }
            val name = Regex("[\\w$.` ]+").matchAt(text, source.startOffset)?.value?.trim()?.substringAfterLast('.') ?: continue
            row("type", source.startOffset, name, target(symbol))
        }
        if (element is FirImport) import(element)
        element.acceptChildren(this)
    }

    private fun use(element: FirStatement) {
        if (element is FirAnnotation) {
            val source = element.source?.takeIf { it.kind is KtRealSourceElementKind } ?: return
            val name = Regex("@(?:\\w+:)?([\\w.`]+)").matchAt(text, source.startOffset)?.groupValues?.get(1) ?: return
            val type = (element.annotationTypeRef as? FirResolvedTypeRef)?.coneType
            row("annotation", source.startOffset, name.substringAfterLast('.'), target(type?.takeUnless { it is ConeErrorType }?.toSymbol(session)))
            return
        }
        if (element is FirResolvedQualifier) {
            val source = element.source?.takeIf { it.kind is KtRealSourceElementKind } ?: return
            val name = text.substring(source.startOffset, source.endOffset)
            element.symbol?.let { row("type", source.startOffset, name.substringAfterLast('.'), target(it)) }
            return
        }
        if (element !is FirQualifiedAccessExpression) return
        val reference = element.calleeReference
        var source = reference.source?.takeIf { it.kind is KtRealSourceElementKind || element is FirImplicitInvokeCall } ?: return
        if (element is FirImplicitInvokeCall) {
            // `f()` calls the value of `f`.
            source = (element.explicitReceiver as? FirQualifiedAccessExpression)?.calleeReference?.source ?: return
        }
        if (source.lighterASTNode.tokenType != KtNodeTypes.REFERENCE_EXPRESSION) return
        val (offset, name) = name(source) ?: return
        val symbol = (reference as? FirResolvedNamedReference)?.takeUnless { it is FirResolvedErrorReference }?.resolvedSymbol
        val sam = symbol?.takeIf { it.origin == FirDeclarationOrigin.SamConstructor } as? FirFunctionSymbol<*>
        val target = target(if (sam != null) sam.resolvedReturnTypeRef.coneType.toSymbol(session) else symbol)
        when (element) {
            is FirCallableReferenceAccess -> row("ref", offset, name, target)
            is FirFunctionCall -> {
                // The site starts with the receiver.
                val tree = source.treeStructure
                var node = source.lighterASTNode
                val shift = source.startOffset - tree.getStartOffset(node)
                val call = tree.getParent(node)
                if (call?.tokenType == KtNodeTypes.CALL_EXPRESSION) node = call else if (element !is FirImplicitInvokeCall) return
                val whole = tree.getParent(node)
                if (whole != null && (whole.tokenType == KtNodeTypes.DOT_QUALIFIED_EXPRESSION || whole.tokenType == KtNodeTypes.SAFE_ACCESS_EXPRESSION)
                    && tree.getStartOffset(whole) != tree.getStartOffset(node)) node = whole
                row("call", tree.getStartOffset(node) + shift, name, target)
            }
            else -> row("type", offset, name, target)
        }
    }

    private fun import(element: FirImport) {
        val source = element.source ?: return
        val full = element.importedFqName?.takeUnless { element.isAllUnder } ?: return
        val provider = session.symbolProvider
        val found = LinkedHashSet<FirBasedSymbol<*>>()
        found += provider.getTopLevelCallableSymbols(full.parent(), full.shortName())
        val names = full.pathSegments()
        for (at in names.indices) {
            val pack = FqName.fromSegments(names.take(at).map { it.asString() })
            fun type(end: Int) = provider.getClassLikeSymbolByClassId(ClassId(pack, FqName.fromSegments(names.subList(at, end).map { it.asString() }), false))
            type(names.size)?.let { found += it }
            val owner = if (at + 1 < names.size) type(names.size - 1) as? FirClassSymbol<*> else null
            owner?.fir?.declarations?.forEach { d ->
                val symbol = d.symbol
                if (symbol is FirCallableSymbol<*> && symbol !is FirConstructorSymbol && symbol.name == full.shortName()) found += symbol
            }
        }
        val name = full.shortName().asString()
        if (found.isEmpty()) row("import", source.startOffset, name, "\t\t\t0")
        for (symbol in found) row("import", source.startOffset, name, target(symbol))
    }
}
