/* Copyright 2026 NotoriousPyro
 *
 * Use of this source code is governed by an MIT-style
 * license that can be found in the LICENSE file or at
 * https://opensource.org/licenses/MIT.
 */

/* Notes what Perl itself makes of each name while it compiles and runs a program.
 *
 * F  a function: package, name as written, file, line. What it means is asked at the end.
 * S  a method of a class written as a name: the same, with the class. Asked at the end too.
 * M  a method that was called, with the function that Perl found.
 * D  a call of has, extends, with and their like, with its arguments.
 * R  a file that was required.
 * P  a package in a file.
 */
#define PERL_NO_GET_CONTEXT
#include "EXTERN.h"
#include "perl.h"
#include "XSUB.h"

#define BUCKETS 65536
typedef struct place { void *op; line_t line; HV *stash; char *file; char *name; void *last; struct place *next; } place;
static place *places[BUCKETS];
static Perl_check_t old_const, old_rv2cv, old_sub, old_method;
static Perl_ppaddr_t old_pp[MAXO], old_entersub, old_require;
static HV *seen;
static AV *functions;
static bool on;

static place *find(void *op, bool make) {
    UV at = (PTR2UV(op) >> 4) % BUCKETS;
    place *p;
    for (p = places[at]; p; p = p->next) if (p->op == op) return p;
    if (!make) return NULL;
    Newxz(p, 1, place);
    p->op = op; p->next = places[at]; places[at] = p;
    return p;
}

static bool ours(const char *file) { return file && *file && *file != '('; }

static void note(pTHX_ SV *text) {
    (void)hv_store_ent(seen, text, newSViv(1), 0);
    SvREFCNT_dec(text);
}

static const char *pack(HV *stash) { return stash && HvNAME(stash) ? HvNAME(stash) : "main"; }

/* The place where a sub was compiled: its package and name, and its file and first line. */
static SV *about(pTHX_ CV *cv) {
    GV *gv = CvGV(cv);
    SV *out = newSVpvs("");
    COP *start = !CvISXSUB(cv) && CvSTART(cv) && (CvSTART(cv)->op_type == OP_NEXTSTATE || CvSTART(cv)->op_type == OP_DBSTATE) ? (COP *)CvSTART(cv) : NULL;
    sv_catpvf(out, "%s\t%s\t%s\t%ld", gv && GvSTASH(gv) ? pack(GvSTASH(gv)) : pack(CvSTASH(cv)), gv ? GvNAME(gv) : "__ANON__",
        CvISXSUB(cv) ? "(xs)" : start && CopFILE(start) ? CopFILE(start) : CvFILE(cv) ? CvFILE(cv) : "", (long)(start ? CopLINE(start) : 0));
    return out;
}

static OP *ck_const(pTHX_ OP *o) {
    if (on && PL_curcop == &PL_compiling && ours(CopFILE(PL_curcop))) {
        place *p = find(o, TRUE);
        p->line = CopLINE(PL_curcop); p->last = NULL;
        note(aTHX_ newSVpvf("P\t%s\t%s", pack(PL_curstash), CopFILE(PL_curcop)));
    }
    return old_const(aTHX_ o);
}

static OP *ck_rv2cv(pTHX_ OP *o) {
    OP *kid = (o->op_flags & OPf_KIDS) ? cUNOPo->op_first : NULL;
    SV *name = kid && kid->op_type == OP_CONST && SvPOK(cSVOPx_sv(kid)) ? newSVsv(cSVOPx_sv(kid)) : NULL;
    o = old_rv2cv(aTHX_ o);
    if (name && on && PL_curcop == &PL_compiling && ours(CopFILE(PL_curcop)) && o && o->op_type == OP_RV2CV && (o->op_flags & OPf_KIDS)) {
        kid = cUNOPo->op_first;
        if (kid && kid->op_type == OP_GV) {
            SV *gv = (SV *)cGVOPx_gv(kid);
            SV *row = newSVpvf("F\t%s\t%s\t%s\t%ld", pack(PL_curstash), SvPV_nolen(name), CopFILE(PL_curcop), (long)CopLINE(PL_curcop));
            if (!hv_exists_ent(seen, row, 0)) { av_push(functions, newSVsv(row)); av_push(functions, SvREFCNT_inc(gv)); }
            note(aTHX_ row);
        }
    }
    SvREFCNT_dec(name);
    return o;
}

static OP *ck_method(pTHX_ OP *o) {
    OP *kid = (o->op_flags & OPf_KIDS) ? cUNOPo->op_first : NULL;
    place *p = kid && kid->op_type == OP_CONST ? find(kid, FALSE) : NULL;
    line_t line = p ? p->line : 0;
    char *name = p && SvPOK(cSVOPx_sv(kid)) ? savepv(SvPV_nolen(cSVOPx_sv(kid))) : NULL;
    o = old_method(aTHX_ o);
    if (name && on && PL_curcop == &PL_compiling) {
        p = find(o, TRUE);
        p->line = line; p->stash = PL_curstash; p->file = savepv(CopFILE(PL_curcop)); p->name = name; p->last = NULL;
    }
    return o;
}

static bool is_method(OP *o) {
    return o->op_type == OP_METHOD_NAMED || o->op_type == OP_METHOD_SUPER || o->op_type == OP_METHOD_REDIR || o->op_type == OP_METHOD_REDIR_SUPER;
}

static OP *ck_sub(pTHX_ OP *o) {
    if (on && PL_curcop == &PL_compiling && (o->op_flags & OPf_KIDS)) {
        OP *first = cUNOPo->op_first, *kid, *last;
        if (!OpHAS_SIBLING(first) && (first->op_flags & OPf_KIDS)) first = cUNOPx(first)->op_first;
        first = OpSIBLING(first);
        for (last = first, kid = first; kid; kid = OpSIBLING(kid)) last = kid;
        if (first && first != last && first->op_type == OP_CONST && SvPOK(cSVOPx_sv(first)) && is_method(last)) {
            place *p = find(last, FALSE);
            if (p && p->name)
                note(aTHX_ newSVpvf("S\t%s\t%s\t%s\t%ld\t%s", pack(PL_curstash), p->name, p->file, (long)p->line, SvPV_nolen(cSVOPx_sv(first))));
        }
    }
    return old_sub(aTHX_ o);
}

static OP *pp_method(pTHX) {
    dVAR;
    OP *op = PL_op, *next = old_pp[op->op_type](aTHX);
    if (on) {
        place *p = find(op, FALSE);
        dSP;
        SV *cv = TOPs;
        if (p && p->name && p->last != (void *)cv && cv && SvTYPE(cv) == SVt_PVCV) {
            SV *own = about(aTHX_ (CV *)cv);
            p->last = cv;
            note(aTHX_ newSVpvf("M\t%s\t%s\t%s\t%ld\t%" SVf, pack(p->stash), p->name, p->file, (long)p->line, SVfARG(own)));
            SvREFCNT_dec(own);
        }
    }
    return next;
}

static const char *declares[] = { "has", "extends", "with", "around", "before", "after", "override", "augment", "attr", NULL };

static OP *pp_entersub(pTHX) {
    if (on && (PL_op->op_flags & OPf_KIDS) && PL_curcop && ours(CopFILE(PL_curcop))) {
        OP *kid = cUNOPx(PL_op)->op_first, *last;
        if (kid && !OpHAS_SIBLING(kid) && (kid->op_flags & OPf_KIDS)) kid = cUNOPx(kid)->op_first;
        for (last = kid; kid; kid = OpSIBLING(kid)) last = kid;
        if (last && last->op_type == OP_NULL && (last->op_flags & OPf_KIDS)) last = cUNOPx(last)->op_first;
        if (last && last->op_type == OP_GV) {
            GV *gv = cGVOPx_gv(last);
            const char **d, *name = isGV_with_GP(gv) ? GvNAME(gv) : "";
            for (d = declares; *d; d++) if (strEQ(*d, name)) {
                dSP;
                SV **mark = PL_stack_base + *PL_markstack_ptr + 1;
                SV *row = newSVpvf("D\t%s\t%s\t%s\t%ld", pack(CopSTASH(PL_curcop)), name, CopFILE(PL_curcop), (long)CopLINE(PL_curcop));
                int n = 0;
                for (; mark < SP && n < 60; mark++, n++) {
                    if (SvROK(*mark) && SvTYPE(SvRV(*mark)) == SVt_PVAV) {
                        AV *list = (AV *)SvRV(*mark); SSize_t i;
                        for (i = 0; i <= av_len(list); i++) { SV **one = av_fetch(list, i, 0); if (one && SvPOK(*one) && SvCUR(*one) < 200 && !strpbrk(SvPV_nolen(*one), "\n\t")) sv_catpvf(row, "\t%s", SvPV_nolen(*one)); }
                    } else if (SvPOK(*mark) && SvCUR(*mark) < 200 && !strpbrk(SvPV_nolen(*mark), "\n\t")) sv_catpvf(row, "\t%s", SvPV_nolen(*mark));
                    if (n == 0 && *name == 'h') break;
                }
                note(aTHX_ row);
            }
        }
    }
    return old_entersub(aTHX);
}

static OP *pp_req(pTHX) {
    if (on && PL_curcop && ours(CopFILE(PL_curcop))) {
        dSP;
        SV *name = TOPs;
        if (SvPOK(name)) note(aTHX_ newSVpvf("R\t%s\t%s\t%ld\t%s", pack(CopSTASH(PL_curcop)), CopFILE(PL_curcop), (long)CopLINE(PL_curcop), SvPV_nolen(name)));
    }
    return old_require(aTHX);
}

static void hook(pTHX_ int type) { old_pp[type] = PL_ppaddr[type]; PL_ppaddr[type] = pp_method; }

MODULE = Judge  PACKAGE = Judge

PROTOTYPES: DISABLE

void
start()
  CODE:
    seen = newHV(); functions = newAV();
    wrap_op_checker(OP_CONST, ck_const, &old_const);
    wrap_op_checker(OP_RV2CV, ck_rv2cv, &old_rv2cv);
    wrap_op_checker(OP_METHOD, ck_method, &old_method);
    wrap_op_checker(OP_ENTERSUB, ck_sub, &old_sub);
    hook(aTHX_ OP_METHOD_NAMED); hook(aTHX_ OP_METHOD_SUPER); hook(aTHX_ OP_METHOD_REDIR); hook(aTHX_ OP_METHOD_REDIR_SUPER);
    old_entersub = PL_ppaddr[OP_ENTERSUB]; PL_ppaddr[OP_ENTERSUB] = pp_entersub;
    old_require = PL_ppaddr[OP_REQUIRE]; PL_ppaddr[OP_REQUIRE] = pp_req;
    on = TRUE;

void
stop()
  CODE:
    on = FALSE;

SV *
rows()
  CODE:
    RETVAL = newRV_inc((SV *)seen);
  OUTPUT:
    RETVAL

void
functions()
  PPCODE:
  {
    SSize_t i;
    for (i = 0; i + 1 <= av_len(functions); i += 2) {
        SV *gv = *av_fetch(functions, i + 1, 0);
        CV *cv = SvROK(gv) ? (CV *)SvRV(gv) : isGV_with_GP(gv) ? GvCV((GV *)gv) : NULL;
        if (cv && SvTYPE((SV *)cv) == SVt_PVCV) {
            mXPUSHs(newSVsv(*av_fetch(functions, i, 0)));
            mXPUSHs((CvROOT(cv) || CvISXSUB(cv)) ? about(aTHX_ cv) : newSVpvs("-"));
        }
    }
  }

SV *
about_sub(SV *ref)
  CODE:
    RETVAL = SvROK(ref) && SvTYPE(SvRV(ref)) == SVt_PVCV ? about(aTHX_ (CV *)SvRV(ref)) : newSVpvs("-");
  OUTPUT:
    RETVAL
