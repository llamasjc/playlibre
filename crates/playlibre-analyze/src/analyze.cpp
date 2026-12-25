#include "Luau/Ast.h"
#include "Luau/AstQuery.h"
#include "Luau/Autocomplete.h"
#include "Luau/BuiltinDefinitions.h"
#include "Luau/Config.h"
#include "Luau/ConfigResolver.h"
#include "Luau/Error.h"
#include "Luau/FileResolver.h"
#include "Luau/Frontend.h"
#include "Luau/Linter.h"
#include "Luau/ToString.h"
#include "Luau/TypeArena.h"

#include <ctype.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <string>
#include <unordered_map>
#include <unordered_set>
#include <vector>

LUAU_FASTINT(LuauTarjanChildLimit)

namespace
{

const char SEP = '\x1f';

struct Resolver : Luau::FileResolver
{
    std::unordered_map<std::string, std::pair<std::string, bool>> sources;
    std::unordered_map<std::string, std::vector<std::pair<std::string, std::string>>> children;

    std::optional<Luau::SourceCode> readSource(const Luau::ModuleName& name) override
    {
        auto it = sources.find(name);
        if (it == sources.end())
            return std::nullopt;
        return Luau::SourceCode{it->second.first, it->second.second ? Luau::SourceCode::Module : Luau::SourceCode::Script};
    }

    static std::optional<std::string> step(const std::string& base, Luau::AstExpr* expr)
    {
        if (expr->is<Luau::AstExprGroup>())
            return base;
        if (auto global = expr->as<Luau::AstExprGlobal>())
        {
            std::string name = global->name.value;
            if (name == "script")
                return base;
            if (name == "game")
                return std::string("game");
            if (name == "workspace")
                return std::string("game") + SEP + "Workspace";
            return std::nullopt;
        }
        if (auto index = expr->as<Luau::AstExprIndexName>())
        {
            std::string name = index->index.value;
            if (name != "Parent")
                return base + SEP + name;
            size_t at = base.rfind(SEP);
            if (at == std::string::npos)
                return std::nullopt;
            return base.substr(0, at);
        }
        if (auto index = expr->as<Luau::AstExprIndexExpr>())
        {
            if (auto key = index->index->as<Luau::AstExprConstantString>())
                return base + SEP + std::string(key->value.data, key->value.size);
            return std::nullopt;
        }
        if (auto call = expr->as<Luau::AstExprCall>())
        {
            auto method = call->func->as<Luau::AstExprIndexName>();
            if (!method || !call->self || call->args.size < 1)
                return std::nullopt;
            auto key = call->args.data[0]->as<Luau::AstExprConstantString>();
            std::string name = method->index.value;
            if (!key || (name != "WaitForChild" && name != "FindFirstChild" && name != "GetService"))
                return std::nullopt;
            return base + SEP + std::string(key->value.data, key->value.size);
        }
        return std::nullopt;
    }

    static Luau::AstExpr* inner(Luau::AstExpr* expr)
    {
        if (auto group = expr->as<Luau::AstExprGroup>())
            return group->expr;
        if (auto index = expr->as<Luau::AstExprIndexName>())
            return index->expr;
        if (auto index = expr->as<Luau::AstExprIndexExpr>())
            return index->expr;
        if (auto call = expr->as<Luau::AstExprCall>(); call && call->self)
            if (auto method = call->func->as<Luau::AstExprIndexName>())
                return method->expr;
        return nullptr;
    }

    std::optional<std::string> path(const std::string& context, Luau::AstExpr* expr)
    {
        Luau::AstExpr* dep = inner(expr);
        if (!dep)
            return step(context, expr);
        auto base = path(context, dep);
        if (!base)
            return std::nullopt;
        return step(*base, expr);
    }

    std::optional<Luau::ModuleInfo> resolveModule(const Luau::ModuleInfo* context, Luau::AstExpr* expr, const Luau::TypeCheckLimits&) override
    {
        if (!context)
            return std::nullopt;
        auto found = step(context->name, expr);
        if (!found)
            return std::nullopt;
        return Luau::ModuleInfo{*found};
    }

    std::string getHumanReadableModuleName(const Luau::ModuleName& name) const override
    {
        std::string out = name;
        for (char& c : out)
            if (c == SEP)
                c = '.';
        return out;
    }
};

struct Analyzer
{
    Resolver resolver;
    Luau::NullConfigResolver config;
    Luau::Frontend frontend;
    std::string out;

    Analyzer()
        : frontend(Luau::SolverMode::Old, &resolver, &config, options())
    {
    }

    static Luau::FrontendOptions options()
    {
        Luau::FrontendOptions o;
        o.runLintChecks = true;
        o.moduleTimeLimitSec = 2.0;
        return o;
    }
};

struct Exprs : Luau::AstVisitor
{
    std::vector<Luau::AstExpr*> list;

    bool visit(Luau::AstExpr* node) override
    {
        list.push_back(node);
        return true;
    }
};

bool exists(Resolver& r, const std::string& path)
{
    size_t at = path.rfind(SEP);
    if (at == std::string::npos)
        return path == "game";
    auto it = r.children.find(path.substr(0, at));
    if (it == r.children.end())
        return false;
    std::string name = path.substr(at + 1);
    for (auto& [child, cls] : it->second)
        if (child == name)
            return true;
    return false;
}

std::string classOf(Resolver& r, const std::string& path)
{
    size_t at = path.rfind(SEP);
    if (at == std::string::npos)
        return path == "game" ? "DataModel" : "";
    auto it = r.children.find(path.substr(0, at));
    if (it == r.children.end())
        return "";
    std::string name = path.substr(at + 1);
    for (auto& [child, cls] : it->second)
        if (child == name)
            return cls;
    return "";
}

bool identifier(const std::string& s)
{
    if (s.empty() || isdigit((unsigned char)s[0]))
        return false;
    for (char c : s)
        if (!isalnum((unsigned char)c) && c != '_')
            return false;
    return true;
}

bool external(Luau::TypeId t)
{
    t = Luau::follow(t);
    if (Luau::get<Luau::ExternType>(t))
        return true;
    if (auto u = Luau::get<Luau::UnionType>(t))
        for (Luau::TypeId o : u->options)
            if (Luau::get<Luau::ExternType>(Luau::follow(o)))
                return true;
    return false;
}

bool keep(Analyzer& a, const std::string& key, const Luau::TypeError& e, std::vector<Luau::AstExpr*>& exprs, bool strict)
{
    const Luau::UnknownProperty* unknown = Luau::get_if<Luau::UnknownProperty>(&e.data);
    const Luau::OptionalValueAccess* optional = Luau::get_if<Luau::OptionalValueAccess>(&e.data);
    if (unknown && !external(unknown->table))
        return true;
    if (optional && !external(optional->optional))
        return true;
    if (!unknown && !optional)
        return true;
    for (Luau::AstExpr* expr : exprs)
    {
        if (expr->location != e.location)
            continue;
        std::optional<std::string> path;
        if (unknown)
        {
            if (auto index = expr->as<Luau::AstExprIndexName>())
                if (auto base = a.resolver.path(key, index->expr))
                    path = *base + SEP + index->index.value;
        }
        else
            path = a.resolver.path(key, expr);
        if (path)
            return !exists(a.resolver, *path);
    }
    return strict;
}

void clean(std::string& out, const std::string& text)
{
    for (char c : text)
        out.push_back(c == '\t' || c == '\n' || c == '\r' ? ' ' : c);
}

void location(std::string& out, const Luau::Location& at)
{
    out += std::to_string(at.begin.line) + '\t' + std::to_string(at.begin.column) + '\t' + std::to_string(at.end.line) + '\t' +
           std::to_string(at.end.column) + '\t';
}

void lint(std::string& out, const Luau::LintWarning& w, char level)
{
    out += level;
    out += '\t';
    location(out, w.location);
    clean(out, std::string(Luau::LintWarning::getName(w.code)) + ": " + w.text);
    out += '\n';
}

} // namespace

extern "C" void* plx_new(const char* defs, size_t len, char** error)
{
    try
    {
        if (FInt::LuauTarjanChildLimit > 0 && FInt::LuauTarjanChildLimit < 15000)
            FInt::LuauTarjanChildLimit.value = 15000;
        auto a = new Analyzer();
        Luau::Frontend& f = a->frontend;
        std::string_view source(defs, len);
        Luau::registerBuiltinGlobals(f, f.globals);
        auto loaded = f.loadDefinitionFile(f.globals, f.globals.globalScope, source, "@playlibre", false, false);
        Luau::registerBuiltinGlobals(f, f.globalsForAutocomplete, true);
        f.loadDefinitionFile(f.globalsForAutocomplete, f.globalsForAutocomplete.globalScope, source, "@playlibre", false, true);
        Luau::freeze(f.globalsForAutocomplete.globalTypes);
        Luau::freeze(f.globals.globalTypes);
        if (!loaded.success && error)
        {
            std::string text;
            for (auto& e : loaded.parseResult.errors)
                text += std::to_string(e.getLocation().begin.line + 1) + ": " + e.getMessage() + "\n";
            if (loaded.module)
                for (auto& e : loaded.module->errors)
                    text += std::to_string(e.location.begin.line + 1) + ": " + Luau::toString(e) + "\n";
            *error = strdup(text.c_str());
        }
        return a;
    }
    catch (...)
    {
        return nullptr;
    }
}

extern "C" void plx_free(void* p)
{
    delete static_cast<Analyzer*>(p);
}

extern "C" void plx_free_string(char* s)
{
    free(s);
}

extern "C" void plx_set(void* p, const char* name, size_t name_len, const char* src, size_t src_len, int module)
{
    auto a = static_cast<Analyzer*>(p);
    try
    {
        std::string key(name, name_len);
        std::pair<std::string, bool> value{std::string(src, src_len), module != 0};
        auto it = a->resolver.sources.find(key);
        if (it != a->resolver.sources.end() && it->second == value)
            return;
        a->resolver.sources[key] = std::move(value);
        a->frontend.markDirty(key);
    }
    catch (...)
    {
    }
}

extern "C" void plx_tree(void* p, const char* text, size_t len)
{
    auto a = static_cast<Analyzer*>(p);
    try
    {
        auto& children = a->resolver.children;
        children.clear();
        std::string_view rest(text, len);
        while (!rest.empty())
        {
            size_t end = rest.find('\n');
            std::string_view line = rest.substr(0, end);
            rest = end == std::string_view::npos ? std::string_view() : rest.substr(end + 1);
            size_t tab = line.find('\t');
            std::string path(line.substr(0, tab));
            std::string cls(tab == std::string_view::npos ? std::string_view() : line.substr(tab + 1));
            size_t at = path.rfind(SEP);
            if (at == std::string::npos)
                continue;
            children[path.substr(0, at)].emplace_back(path.substr(at + 1), cls);
        }
    }
    catch (...)
    {
    }
}

extern "C" void plx_remove(void* p, const char* name, size_t name_len)
{
    auto a = static_cast<Analyzer*>(p);
    try
    {
        std::string key(name, name_len);
        if (a->resolver.sources.erase(key))
        {
            a->frontend.markDirty(key);
            a->frontend.clearModules({key});
        }
    }
    catch (...)
    {
    }
}

extern "C" const char* plx_check(void* p, const char* name, size_t name_len, size_t* out_len)
{
    auto a = static_cast<Analyzer*>(p);
    std::string& out = a->out;
    out.clear();
    try
    {
        std::string key(name, name_len);
        Luau::CheckResult result = a->frontend.check(key);
        Exprs exprs;
        if (Luau::SourceModule* source = a->frontend.getSourceModule(key); source && source->root)
            source->root->visit(&exprs);
        Luau::ModulePtr module = a->frontend.moduleResolver.getModule(key);
        bool strict = module && module->mode == Luau::Mode::Strict;
        for (auto& e : result.errors)
        {
            if (e.moduleName != key || !keep(*a, key, e, exprs.list, strict))
                continue;
            out += "E\t";
            location(out, e.location);
            if (auto syntax = Luau::get_if<Luau::SyntaxError>(&e.data))
                clean(out, syntax->message);
            else
                clean(out, Luau::toString(e, Luau::TypeErrorToStringOptions{&a->resolver}));
            out += '\n';
        }
        for (auto& w : result.lintResult.errors)
            lint(out, w, 'E');
        for (auto& w : result.lintResult.warnings)
            lint(out, w, 'W');
    }
    catch (const std::exception& e)
    {
        out += "E\t0\t0\t0\t0\t";
        clean(out, e.what());
        out += '\n';
    }
    catch (...)
    {
    }
    *out_len = out.size();
    return out.data();
}

extern "C" const char* plx_complete(void* p, const char* name, size_t name_len, uint32_t line, uint32_t column, size_t* out_len)
{
    auto a = static_cast<Analyzer*>(p);
    std::string& out = a->out;
    out.clear();
    try
    {
        std::string key(name, name_len);
        Luau::FrontendOptions o = Analyzer::options();
        o.retainFullTypeGraphs = true;
        o.forAutocomplete = true;
        o.runLintChecks = false;
        a->frontend.check(key, o);
        Luau::AutocompleteResult result = Luau::autocomplete(
            a->frontend,
            key,
            Luau::Position{line, column},
            [](std::string, std::optional<const Luau::ExternType*>, std::optional<std::string>) -> std::optional<Luau::AutocompleteEntryMap>
            {
                return std::nullopt;
            }
        );
        Luau::ToStringOptions opts;
        opts.exhaustive = false;
        opts.maxTypeLength = 120;
        opts.functionTypeArguments = true;
        std::unordered_set<std::string> added;
        if (!result.ancestry.empty())
            if (auto index = result.ancestry.back()->as<Luau::AstExprIndexName>())
                if (auto base = a->resolver.path(key, index->expr))
                {
                    if (auto it = a->resolver.children.find(*base); it != a->resolver.children.end() && index->op == '.')
                        for (auto& [child, cls] : it->second)
                            if (!result.entryMap.count(child) && !added.count(child) && identifier(child))
                            {
                                added.insert(child);
                                out += std::to_string(int(Luau::AutocompleteEntryKind::Property)) + '\t';
                                clean(out, child);
                                out += "\t";
                                clean(out, cls);
                                out += "\t\t\n";
                            }
                    std::string cls = classOf(a->resolver, *base);
                    std::optional<Luau::TypeFun> fun = cls.empty() ? std::nullopt : a->frontend.globalsForAutocomplete.globalScope->lookupType(cls);
                    Luau::TypeId t = fun ? Luau::follow(fun->type) : nullptr;
                    while (t)
                    {
                        auto et = Luau::get<Luau::ExternType>(t);
                        if (!et)
                            break;
                        for (auto& [name, prop] : et->props)
                        {
                            if (result.entryMap.count(name) || added.count(name) || !prop.readTy)
                                continue;
                            bool fn = Luau::get<Luau::FunctionType>(Luau::follow(*prop.readTy)) ||
                                      Luau::get<Luau::IntersectionType>(Luau::follow(*prop.readTy));
                            if ((index->op == ':') != fn)
                                continue;
                            added.insert(name);
                            out += std::to_string(int(Luau::AutocompleteEntryKind::Property)) + '\t';
                            clean(out, name);
                            out += '\t';
                            clean(out, Luau::toString(*prop.readTy, opts));
                            out += fn ? "\ta\t\n" : "\t\t\n";
                        }
                        t = et->parent ? Luau::follow(*et->parent) : nullptr;
                    }
                }
        for (auto& [label, entry] : result.entryMap)
        {
            out += std::to_string(int(entry.kind)) + '\t';
            clean(out, label);
            out += '\t';
            if (entry.type && entry.kind != Luau::AutocompleteEntryKind::Keyword)
                clean(out, Luau::toString(*entry.type, opts));
            out += '\t';
            if (entry.deprecated)
                out += 'd';
            if (entry.wrongIndexType)
                out += 'w';
            if (entry.typeCorrect != Luau::TypeCorrectKind::None)
                out += 't';
            if (entry.parens == Luau::ParenthesesRecommendation::CursorAfter)
                out += 'a';
            if (entry.parens == Luau::ParenthesesRecommendation::CursorInside)
                out += 'i';
            if (entry.replaceDotWithColon)
                out += 'c';
            out += '\t';
            if (entry.insertText)
                clean(out, *entry.insertText);
            out += '\n';
        }
    }
    catch (...)
    {
        out.clear();
    }
    *out_len = out.size();
    return out.data();
}
