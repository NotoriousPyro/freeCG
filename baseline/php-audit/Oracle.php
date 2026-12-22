<?php
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

namespace FreecgAudit;

use PhpParser\Node;
use PhpParser\NodeFinder;
use PHPStan\Analyser\Scope;
use PHPStan\Node\FileNode;
use PHPStan\Node\FunctionCallableNode;
use PHPStan\Node\MethodCallableNode;
use PHPStan\Node\StaticMethodCallableNode;
use PHPStan\Reflection\ClassReflection;
use PHPStan\Reflection\ReflectionProvider;
use PHPStan\Rules\Rule;
use PHPStan\Type\Type;
use PHPStan\Type\UnionType;

/**
 * A PHPStan rule that reports nothing. It writes what every call, class name and
 * callable denotes as JSON lines to $AUDIT_OUT/<pid>.jsonl:
 * [file, byte offset of the name, kind, name, [[file, line, name]...] or null]
 *
 * @implements Rule<Node>
 */
final class Oracle implements Rule
{
    public function __construct(private ReflectionProvider $classes)
    {
    }

    public function getNodeType(): string
    {
        return Node::class;
    }

    private function emit(Scope $scope, Node $at, string $kind, string $name, ?array $targets): void
    {
        $file = $scope->isInTrait() ? $scope->getTraitReflection()->getFileName() : $scope->getFile();
        $line = json_encode([$file, $at->getStartFilePos(), $kind, $name, $targets], JSON_INVALID_UTF8_SUBSTITUTE);
        file_put_contents(getenv('AUDIT_OUT') . '/' . getmypid() . '.jsonl', $line . "\n", FILE_APPEND);
    }

    private function place(ClassReflection $class): array
    {
        return [$class->getFileName(), $class->getNativeReflection()->getStartLine(), $class->getNativeReflection()->getShortName()];
    }

    /** Declarations of a method in all classes that the type can be. */
    private function methods(Type $type, string $name): ?array
    {
        $found = [];
        foreach ($type instanceof UnionType ? $type->getTypes() : [$type] as $part) {
            $own = [];
            foreach ($part->getObjectClassReflections() as $class) {
                $native = $class->getNativeReflection();
                if ($native->hasMethod($name)) {
                    $method = $native->getMethod($name);
                    $own[] = [$method->getFileName() ?: null, $method->getStartLine(), $name];
                }
            }
            if (!$own && $part->getObjectClassReflections()) {
                return null;
            }
            // An intersection has the method from any of its parts.
            $found = array_merge($found, $own);
        }
        return $found ? array_values(array_unique($found, SORT_REGULAR)) : null;
    }

    private function named(Node\Name $name, Scope $scope): ?Type
    {
        return $scope->resolveTypeByName($name);
    }

    public function processNode(Node $node, Scope $scope): array
    {
        if ($node instanceof MethodCallableNode || $node instanceof StaticMethodCallableNode || $node instanceof FunctionCallableNode) {
            $node = $node->getOriginalNode();
        }
        if ($node instanceof FileNode) {
            foreach ((new NodeFinder())->findInstanceOf($node->getNodes(), Node\Name::class) as $name) {
                $full = $name->toString();
                $known = !$name->isSpecialClassName() && $this->classes->hasClass($full);
                $this->emit($scope, $name, 'class', $full, $known ? [$this->place($this->classes->getClass($full))] : null);
            }
        } elseif ($node instanceof Node\Expr\MethodCall || $node instanceof Node\Expr\NullsafeMethodCall) {
            if ($node->name instanceof Node\Identifier) {
                $type = $scope->getType($node->var);
                $this->emit($scope, $node->name, 'call', $node->name->name, $this->methods($type, $node->name->name));
            }
        } elseif ($node instanceof Node\Expr\StaticCall) {
            if ($node->name instanceof Node\Identifier) {
                $type = $node->class instanceof Node\Name
                    ? $this->named($node->class, $scope)
                    : $scope->getType($node->class)->getObjectTypeOrClassStringObjectType();
                $this->emit($scope, $node->name, 'call', $node->name->name, $this->methods($type, $node->name->name));
            }
        } elseif ($node instanceof Node\Expr\FuncCall && $node->name instanceof Node\Name) {
            $target = null;
            if ($this->classes->hasFunction($node->name, $scope)) {
                $function = $this->classes->getFunction($node->name, $scope);
                $target = [[$function->getFileName(), null, $function->getName()]];
            }
            $this->emit($scope, $node->name, 'call', $node->name->toString(), $target);
        } elseif ($node instanceof Node\Expr\New_) {
            $target = null;
            if (!$node->class instanceof Node\Stmt\Class_) {
                $type = $node->class instanceof Node\Name ? $this->named($node->class, $scope) : $scope->getType($node);
                $target = array_map(fn ($class) => $this->place($class), $type->getObjectClassReflections()) ?: null;
            }
            $this->emit($scope, $node, 'new', '', $target);
        } elseif ($node instanceof Node\Expr\Array_ && count($node->items) === 2) {
            $last = $node->items[1]?->value;
            if ($last instanceof Node\Scalar\String_) {
                foreach ($scope->getType($node)->getConstantArrays() as $array) {
                    foreach ($array->findTypeAndMethodNames() as $pair) {
                        if (!$pair->isUnknown()) {
                            $this->emit($scope, $last, 'value', $last->value, $this->methods($pair->getType(), $pair->getMethod()));
                        }
                    }
                }
            }
        } elseif ($node instanceof Node\Arg && $node->value instanceof Node\Scalar\String_) {
            $text = $node->value->value;
            if (preg_match('/^\\\\?\w+(\\\\\w+)*$/', $text)) {
                $name = new Node\Name\FullyQualified(ltrim($text, '\\'));
                if ($this->classes->hasFunction($name, null)) {
                    $function = $this->classes->getFunction($name, null);
                    $this->emit($scope, $node->value, 'value', $text, [[$function->getFileName(), null, $function->getName()]]);
                }
            }
        }
        return [];
    }
}
